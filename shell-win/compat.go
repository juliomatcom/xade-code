package main

import (
	"context"
	"errors"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"sort"
	"strings"
	"syscall"
	"time"

	"mvdan.cc/sh/v3/expand"
	"mvdan.cc/sh/v3/interp"
	"mvdan.cc/sh/v3/syntax"
)

// unexportedVarEnv adds a shell variable visible to the interpreter but never
// exported to child processes. Windows needs OSTYPE=msys so Claude's snapshot
// takes its msys branch without leaking OSTYPE into the child environment.
type unexportedVarEnv struct {
	base  expand.Environ
	name  string
	value string
}

func (e unexportedVarEnv) Get(name string) expand.Variable {
	if name == e.name {
		return expand.Variable{Set: true, Kind: expand.String, Str: e.value}
	}
	return e.base.Get(name)
}

func (e unexportedVarEnv) Each(fn func(string, expand.Variable) bool) {
	e.base.Each(func(name string, vr expand.Variable) bool {
		if name == e.name {
			return true
		}
		return fn(name, vr)
	})
}

func withUnexportedVar(base expand.Environ, name, value string) expand.Environ {
	return unexportedVarEnv{base: base, name: name, value: value}
}

func defaultShellOSType(goos string) string {
	switch goos {
	case "windows":
		return "msys"
	case "linux":
		return "linux-gnu"
	case "darwin":
		return "darwin"
	case "freebsd":
		return "freebsd"
	default:
		if goos == "" {
			return runtime.GOOS
		}
		return goos
	}
}

// withDefaultShellOSType supplies bash's unexported OSTYPE when the host does
// not already define it. Windows always uses msys so Claude's snapshot takes
// its Windows branch and child processes never see OSTYPE.
func withDefaultShellOSType(base expand.Environ, goos string) expand.Environ {
	if goos == "windows" {
		return withUnexportedVar(base, "OSTYPE", "msys")
	}
	if base.Get("OSTYPE").IsSet() {
		return base
	}
	return withUnexportedVar(base, "OSTYPE", defaultShellOSType(goos))
}

type snapshotSourceKey struct{}

func inSnapshotSource(ctx context.Context) bool {
	value, _ := ctx.Value(snapshotSourceKey{}).(bool)
	return value
}

type sourceEdit struct {
	start       int
	end         int
	replacement string
}

func unexportSnippet(names []string) string {
	parts := make([]string, 0, len(names))
	for _, name := range names {
		parts = append(parts, fmt.Sprintf(
			"if [ -n \"${%s+x}\" ]; then __xade_unexport_tmp=$%s; unset %s; %s=$__xade_unexport_tmp; unset __xade_unexport_tmp; else unset %s; fi",
			name, name, name, name, name,
		))
	}
	return strings.Join(parts, "; ")
}

func applySourceEdits(src string, edits []sourceEdit) (string, bool) {
	if len(edits) == 0 {
		return src, false
	}
	sort.Slice(edits, func(i, j int) bool { return edits[i].start < edits[j].start })
	var b strings.Builder
	last := 0
	for _, edit := range edits {
		if edit.start < last || edit.start < 0 || edit.start > len(src) || edit.end > len(src) {
			continue
		}
		b.WriteString(src[last:edit.start])
		b.WriteString(edit.replacement)
		last = edit.end
	}
	b.WriteString(src[last:])
	return b.String(), true
}

// rewriteSourceText strips only declaration options mvdan rejects (`local +i`
// and `local +r`), replacing them with spaces to keep byte offsets stable.
func rewriteSourceText(src string) (string, bool) {
	file, err := parseScript(src, "bash")
	if err != nil {
		return src, false
	}
	var edits []sourceEdit
	syntax.Walk(file, func(node syntax.Node) bool {
		decl, ok := node.(*syntax.DeclClause)
		if !ok || decl == nil || decl.Variant == nil {
			return true
		}
		switch decl.Variant.Value {
		case "local", "declare", "typeset", "export", "readonly", "nameref":
		default:
			return true
		}
		for _, arg := range decl.Args {
			if arg == nil || arg.Value == nil || !arg.Naked {
				continue
			}
			value := arg.Value.Lit()
			if value != "+i" && value != "+r" {
				continue
			}
			start := int(arg.Value.Pos().Offset())
			end := int(arg.Value.End().Offset())
			if start < 0 || end <= start || end > len(src) || src[start:end] != value {
				continue
			}
			edits = append(edits, sourceEdit{
				start:       start,
				end:         end,
				replacement: strings.Repeat(" ", end-start),
			})
		}
		return true
	})
	return applySourceEdits(src, edits)
}

// rewritePlusXDecls rewrites `declare +x NAME` into a guarded unset/reassign
// so mvdan removes the export attribute instead of rejecting the plus-option.
func rewritePlusXDecls(src string) (string, bool) {
	file, err := parseScript(src, "bash")
	if err != nil {
		return src, false
	}
	var edits []sourceEdit
	syntax.Walk(file, func(node syntax.Node) bool {
		decl, ok := node.(*syntax.DeclClause)
		if !ok || decl == nil || decl.Variant == nil {
			return true
		}
		switch decl.Variant.Value {
		case "local", "declare", "typeset", "export", "readonly", "nameref":
		default:
			return true
		}
		hasUnexport := false
		var names []string
		for _, arg := range decl.Args {
			if arg == nil || !arg.Naked {
				continue
			}
			if arg.Value == nil {
				if arg.Name != nil && validShellName(arg.Name.Value) {
					names = append(names, arg.Name.Value)
				}
				continue
			}
			value := arg.Value.Lit()
			if value == "+x" {
				hasUnexport = true
			} else if validShellName(value) {
				names = append(names, value)
			}
		}
		if !hasUnexport || len(names) == 0 {
			return true
		}
		start := int(decl.Pos().Offset())
		end := int(decl.End().Offset())
		if start >= 0 && end > start && end <= len(src) {
			edits = append(edits, sourceEdit{
				start:       start,
				end:         end,
				replacement: unexportSnippet(names),
			})
		}
		return true
	})
	rewritten, changed := applySourceEdits(src, edits)
	if !changed {
		return src, false
	}
	if _, err := parseScript(rewritten, "bash"); err != nil {
		return src, false
	}
	return rewritten, true
}

func rewriteSourceAll(src string) (string, bool) {
	rewritten, changedX := rewritePlusXDecls(src)
	rewritten, changedIR := rewriteSourceText(rewritten)
	return rewritten, changedX || changedIR
}

func supportedShoptOption(name string) bool {
	switch name {
	case "dotglob", "expand_aliases", "extglob", "globstar",
		"lastpipe", "nocaseglob", "nullglob":
		return true
	}
	return false
}

func supportedSetOption(name string) bool {
	switch name {
	case "allexport", "errexit", "noexec", "noglob", "nounset", "xtrace", "pipefail":
		return true
	}
	return false
}

// runShopt ignores bash shopt options mvdan does not implement while sourcing
// the Claude snapshot; user commands keep mvdan's normal errors.
func (s *shellRun) runShopt(ctx context.Context, original []string) error {
	if !inSnapshotSource(ctx) {
		hc := interp.HandlerCtx(ctx)
		return hc.Builtin(ctx, original)
	}
	args := original[1:]
	if len(args) >= 2 && (args[0] == "-s" || args[0] == "-u") {
		mode := args[0]
		allNames := true
		for _, arg := range args[1:] {
			if strings.HasPrefix(arg, "-") && arg != "-" {
				allNames = false
				break
			}
		}
		if allNames {
			var kept []string
			for _, name := range args[1:] {
				if supportedShoptOption(name) {
					kept = append(kept, name)
				}
			}
			if len(kept) == 0 {
				return nil
			}
			call := append([]string{"shopt", mode}, kept...)
			hc := interp.HandlerCtx(ctx)
			return hc.Builtin(ctx, call)
		}
	}
	hc := interp.HandlerCtx(ctx)
	return hc.Builtin(ctx, original)
}

// runSet ignores unsupported `set -o` options only while sourcing the Claude
// snapshot; user commands keep mvdan's normal errors. Option parsing stops at
// `--` or the first positional argument.
func (s *shellRun) runSet(ctx context.Context, original []string) error {
	hc := interp.HandlerCtx(ctx)
	if !inSnapshotSource(ctx) {
		return hc.Builtin(ctx, original)
	}
	args := original[1:]
	kept := make([]string, 0, len(args))
	changed := false
	for i := 0; i < len(args); i++ {
		arg := args[i]
		if arg == "--" || (!strings.HasPrefix(arg, "-") && !strings.HasPrefix(arg, "+")) {
			kept = append(kept, args[i:]...)
			break
		}
		if (arg == "-o" || arg == "+o") && i+1 < len(args) {
			name := args[i+1]
			if supportedSetOption(name) {
				kept = append(kept, arg, name)
			} else {
				changed = true
			}
			i++
			continue
		}
		kept = append(kept, arg)
	}
	if !changed {
		return hc.Builtin(ctx, original)
	}
	if len(kept) == 0 {
		return nil
	}
	return hc.Builtin(ctx, append([]string{"set"}, kept...))
}

type execOptions struct {
	hasOption  bool
	emptyEnv   bool
	login      bool
	argv0      string
	hasArgv0   bool
	command    []string
	parseError string
}

func parseExecOptions(args []string) execOptions {
	var opts execOptions
	for i := 0; i < len(args); i++ {
		arg := args[i]
		if arg == "--" {
			opts.hasOption = true
			opts.command = args[i+1:]
			return opts
		}
		if arg == "-" || !strings.HasPrefix(arg, "-") {
			opts.command = args[i:]
			return opts
		}
		opts.hasOption = true
		for pos := 1; pos < len(arg); pos++ {
			switch arg[pos] {
			case 'c':
				opts.emptyEnv = true
			case 'l':
				opts.login = true
			case 'a':
				tail := arg[pos+1:]
				if tail != "" {
					opts.argv0 = tail
					opts.hasArgv0 = true
				} else if i+1 < len(args) {
					i++
					opts.argv0 = args[i]
					opts.hasArgv0 = true
				} else {
					opts.parseError = "exec: -a: option requires an argument"
					return opts
				}
				pos = len(arg)
			default:
				opts.parseError = fmt.Sprintf("exec: -%c: invalid option", arg[pos])
				return opts
			}
		}
	}
	return opts
}

// tryExec implements exec, including -a/-c/-l and the 126 status for
// non-executable targets. `exec` without a command stays with mvdan's builtin
// so redirections still apply.
func (s *shellRun) tryExec(ctx context.Context, original []string) (bool, error) {
	opts := parseExecOptions(original[1:])
	if opts.parseError != "" {
		hc := interp.HandlerCtx(ctx)
		fmt.Fprintln(hc.Stderr, opts.parseError)
		fmt.Fprintln(hc.Stderr, "exec: usage: exec [-cl] [-a name] [command [argument ...]] [redirection ...]")
		return true, interp.ExitStatus(2)
	}
	if len(original) <= 1 {
		return false, nil
	}
	if len(opts.command) == 0 {
		return true, nil
	}
	return true, s.runExecOptions(ctx, opts)
}

func (s *shellRun) execTargetExists(hc interp.HandlerContext, name string) bool {
	chars := "/"
	if s.goos == "windows" {
		chars = `:\/`
	}
	if strings.ContainsAny(name, chars) {
		candidate := s.pathMap.mapPath(name)
		if !filepath.IsAbs(candidate) && !isWindowsAbs(candidate) {
			candidate = filepath.Join(hc.Dir, candidate)
		}
		if _, err := os.Stat(candidate); err == nil {
			return true
		}
		if s.goos == "windows" {
			for _, ext := range windowsPathExts(s.pathext) {
				if _, err := os.Stat(candidate + ext); err == nil {
					return true
				}
			}
		}
		return false
	}
	for _, dir := range splitPathListForOS(s.goos, hc.Env.Get("PATH").String()) {
		if dir == "" {
			dir = "."
		}
		candidate := joinExecPath(dir, name)
		if s.goos != "windows" || hasFileExtension(name) {
			if _, err := os.Stat(candidate); err == nil {
				return true
			}
			if s.goos != "windows" {
				continue
			}
		}
		if _, err := os.Stat(candidate); err == nil {
			return true
		}
		for _, ext := range windowsPathExts(s.pathext) {
			if _, err := os.Stat(candidate + ext); err == nil {
				return true
			}
		}
	}
	return false
}

func (s *shellRun) runExecOptions(ctx context.Context, opts execOptions) error {
	hc := interp.HandlerCtx(ctx)
	if s.goos == "windows" {
		if _, wrapped := hc.Env.(pathEnv); !wrapped {
			ctx = withPathEnvContext(ctx, s.pathMap)
			hc = interp.HandlerCtx(ctx)
		}
	}
	lookup := func(name string) (string, bool) {
		vr := hc.Env.Get(name)
		if !vr.IsSet() {
			return "", false
		}
		return vr.Str, true
	}
	noPathConv := false
	if value, ok := lookup("MSYS_NO_PATHCONV"); ok && value != "" && value != "0" {
		noPathConv = true
	}
	mapped := s.pathMap.mapPathArgs(opts.command, noPathConv)

	argv0 := mapped[0]
	if opts.hasArgv0 {
		argv0 = opts.argv0
	}
	if opts.login {
		argv0 = "-" + argv0
	}

	if s.goos == "windows" && !noPathConv && s.hostShell != "" &&
		(argsNeedHostPOSIXPath(s.goos, opts.command, s.pathMap) ||
			s.windowsScriptTarget(hc, mapped)) {
		return s.runExecViaHostBash(ctx, hc, opts, argv0)
	}

	path, err := interp.LookPathDir(hc.Dir, hc.Env, mapped[0])
	if err != nil {
		fmt.Fprintln(hc.Stderr, err)
		if s.execTargetExists(hc, mapped[0]) {
			return interp.Exit(126)
		}
		return interp.Exit(127)
	}
	cmd := newExecCommand(ctx, path)
	cmd.Args = append([]string{argv0}, mapped[1:]...)
	if opts.emptyEnv {
		cmd.Env = []string{}
	} else {
		cmd.Env = exportedEnv(hc.Env)
	}
	cmd.Dir = hc.Dir
	cmd.Stdin = hc.Stdin
	cmd.Stdout = hc.Stdout
	cmd.Stderr = hc.Stderr
	if err := cmd.Start(); err != nil {
		if errors.Is(err, syscall.ENOEXEC) {
			// Run a no-shebang script through the host shell like a shell would.
			return s.runExecViaHostBash(ctx, hc, opts, argv0)
		}
		fmt.Fprintln(hc.Stderr, err)
		if errors.Is(err, os.ErrNotExist) || errors.Is(err, syscall.ENOENT) {
			return interp.Exit(127)
		}
		return interp.Exit(126)
	}
	err = cmd.Wait()
	if err == nil {
		return interp.Exit(0)
	}
	if ctx.Err() != nil {
		return ctx.Err()
	}
	var exitErr *exec.ExitError
	if errors.As(err, &exitErr) {
		if status, ok := exitErr.Sys().(syscall.WaitStatus); ok && status.Signaled() {
			return interp.Exit(128 + int(status.Signal()))
		}
		if code := exitErr.ExitCode(); code >= 0 {
			return interp.Exit(code)
		}
		return interp.Exit(1)
	}
	fmt.Fprintln(hc.Stderr, err)
	return interp.Exit(1)
}

func newExecCommand(ctx context.Context, path string) *exec.Cmd {
	cmd := exec.CommandContext(ctx, path)
	if runtime.GOOS != "windows" {
		cmd.Cancel = func() error {
			if cmd.Process == nil {
				return nil
			}
			return cmd.Process.Signal(os.Interrupt)
		}
		cmd.WaitDelay = 2 * time.Second
	}
	return cmd
}

// runExecViaHostBash runs exec through the real Git Bash, preserving argv0
// with bash's own exec -a.
func (s *shellRun) runExecViaHostBash(ctx context.Context, hc interp.HandlerContext, opts execOptions, argv0 string) error {
	if s.hostShell == "" {
		return interp.Exit(127)
	}
	bashArgs := []string{"-c", `argv0="$1"; shift; exec -a "$argv0" "$@"`, "--", argv0}
	bashArgs = append(bashArgs, opts.command...)
	cmd := exec.CommandContext(ctx, s.hostShell, bashArgs...)
	cmd.Dir = hc.Dir
	if opts.emptyEnv {
		cmd.Env = []string{}
	} else {
		cmd.Env = exportedEnv(hc.Env)
	}
	cmd.Stdin = hc.Stdin
	cmd.Stdout = hc.Stdout
	cmd.Stderr = hc.Stderr
	err := cmd.Run()
	if err == nil {
		return interp.Exit(0)
	}
	var exitErr *exec.ExitError
	if errors.As(err, &exitErr) {
		if status, ok := exitErr.Sys().(syscall.WaitStatus); ok && status.Signaled() {
			return interp.Exit(128 + int(status.Signal()))
		}
		if code := exitErr.ExitCode(); code >= 0 {
			return interp.Exit(code)
		}
		return interp.Exit(1)
	}
	fmt.Fprintln(hc.Stderr, err)
	return interp.Exit(127)
}

func (s *shellRun) mappedOpenPath(path, dir string) string {
	if s.goos == "windows" && path == "/dev/null" {
		return "NUL"
	}
	mapped := s.pathMap.mapPath(path)
	if mapped != "" && !filepath.IsAbs(mapped) && !isWindowsAbs(mapped) {
		mapped = filepath.Join(dir, mapped)
	}
	return s.pathMap.mapPath(mapped)
}

func (s *shellRun) sourceKey(mappedPath string) string {
	key := filepath.Clean(mappedPath)
	if s.goos == "windows" {
		key = strings.ToLower(key)
	}
	return key
}

func (s *shellRun) looksLikeSnapshotPath(path string) bool {
	base := strings.ToLower(filepath.Base(filepath.ToSlash(path)))
	return strings.Contains(base, "snapshot")
}

func looksLikeSnapshotContent(path, content string) bool {
	base := strings.ToLower(filepath.Base(filepath.ToSlash(path)))
	return strings.Contains(base, "snapshot") ||
		strings.Contains(content, "# Snapshot file") ||
		strings.Contains(content, "Shadow find/grep")
}

// prepareSourceRewrite reads a sourced file and returns rewritten text when
// known-incompatible declaration syntax needs rewriting. The rewritten text is
// served through openHandler so source keeps its $@ and return semantics.
func (s *shellRun) prepareSourceRewrite(arg, dir string) (string, bool, bool, string, bool) {
	mapped := s.mappedOpenPath(arg, dir)
	if mapped == "" || mapped == "NUL" {
		return "", false, false, "", false
	}
	data, err := os.ReadFile(mapped)
	if err != nil {
		return "", false, false, "", false
	}
	content := string(data)
	rewritten, changed := rewriteSourceAll(content)
	isSnapshot := looksLikeSnapshotContent(mapped, content)
	return rewritten, changed, isSnapshot, s.sourceKey(mapped), true
}

func (s *shellRun) storeSourceRewrite(key, content string) {
	s.rewriteMu.Lock()
	if s.rewrites == nil {
		s.rewrites = make(map[string]string)
	}
	s.rewrites[key] = content
	s.rewriteMu.Unlock()
}

func (s *shellRun) lookupSourceRewrite(mappedPath string) (string, bool) {
	if mappedPath == "" || mappedPath == "NUL" {
		return "", false
	}
	s.rewriteMu.Lock()
	defer s.rewriteMu.Unlock()
	content, ok := s.rewrites[s.sourceKey(mappedPath)]
	return content, ok
}

func (s *shellRun) clearSourceRewrite(key string) {
	s.rewriteMu.Lock()
	delete(s.rewrites, key)
	s.rewriteMu.Unlock()
}
