package main

import (
	"context"
	"errors"
	"fmt"
	"math"
	"os"
	"os/exec"
	"strings"
	"syscall"

	"mvdan.cc/sh/v3/expand"
	"mvdan.cc/sh/v3/interp"
)

func clampExitCode(code int) int {
	if code > math.MaxInt32 {
		return math.MaxInt32
	}
	return code
}

type rawExitError struct {
	code int
}

func (e *rawExitError) Error() string {
	return fmt.Sprintf("exit status %d", e.code)
}

func (e *rawExitError) ExitCode() int {
	return e.code
}

func rawExitCode(err error) (int, bool) {
	var raw *rawExitError
	if errors.As(err, &raw) {
		return raw.code, true
	}
	return 0, false
}

// exitStatusForCode keeps a non-zero raw Windows exit whose low byte is zero
// from being recorded as success.
func exitStatusForCode(code int) interp.ExitStatus {
	if code == 0 {
		return 0
	}
	low := uint8(code)
	if low == 0 {
		return interp.ExitStatus(1)
	}
	return interp.ExitStatus(low)
}

func brokenPipeExitCode(err error) (int, bool) {
	if err == nil {
		return 0, false
	}
	text := strings.ToLower(err.Error())
	broken := errors.Is(err, syscall.EPIPE) ||
		strings.Contains(text, "broken pipe") ||
		strings.Contains(text, "pipe has been ended") ||
		strings.Contains(text, "pipe is being closed")
	if !broken {
		return 0, false
	}
	var exitErr *exec.ExitError
	if errors.As(err, &exitErr) && exitErr.ExitCode() >= 0 {
		return exitErr.ExitCode(), true
	}
	return 141, true
}

// pathEnv exposes a PATH converted for the target OS to both command lookup
// and the child environment.
type pathEnv struct {
	base expand.Environ
	ctx  pathContext
}

func pathEnvName(goos, name string) bool {
	if goos == "windows" {
		return strings.EqualFold(name, "PATH")
	}
	return name == "PATH"
}

func convertPathVariable(ctx pathContext, vr expand.Variable) expand.Variable {
	if !vr.IsSet() || (vr.Kind != expand.String && vr.Kind != expand.Unknown) {
		return vr
	}
	vr.Str = convertPathListForOS(ctx, vr.Str)
	if vr.Kind == expand.Unknown {
		vr.Kind = expand.String
	}
	return vr
}

func (e pathEnv) Get(name string) expand.Variable {
	vr := e.base.Get(name)
	if pathEnvName(e.ctx.goos, name) {
		return convertPathVariable(e.ctx, vr)
	}
	return vr
}

func (e pathEnv) Each(fn func(name string, vr expand.Variable) bool) {
	e.base.Each(func(name string, vr expand.Variable) bool {
		if pathEnvName(e.ctx.goos, name) {
			vr = convertPathVariable(e.ctx, vr)
		}
		return fn(name, vr)
	})
}

func withPathEnvContext(ctx context.Context, pc pathContext) context.Context {
	hc := interp.HandlerCtx(ctx)
	hc.Env = pathEnv{base: hc.Env, ctx: pc}
	return interp.WithHandlerContext(ctx, hc)
}

func exportedEnv(env expand.Environ) []string {
	list := make([]string, 0, 64)
	index := make(map[string]int, 64)
	env.Each(func(name string, vr expand.Variable) bool {
		i, seen := index[name]
		switch {
		case vr.IsSet() && vr.Exported && vr.Kind == expand.String:
			if seen {
				list[i] = name + "=" + vr.String()
			} else {
				index[name] = len(list)
				list = append(list, name+"="+vr.String())
			}
		case vr.IsSet() || !vr.Local:
			if seen {
				list[i] = ""
				delete(index, name)
			}
		}
		return true
	})
	out := list[:0]
	for _, item := range list {
		if item != "" {
			out = append(out, item)
		}
	}
	return out
}

func pathListHasUnmappedPOSIX(ctx pathContext, value string) bool {
	for _, segment := range splitPathListForOS("windows", value) {
		if !strings.HasPrefix(segment, "/") || strings.HasPrefix(segment, "//") {
			continue
		}
		if ctx.mapPath(segment) == segment {
			return true
		}
	}
	return false
}

func argNeedsHostPOSIXPath(goos, arg string, ctx pathContext) bool {
	if goos != "windows" {
		return false
	}
	if arg == "" || arg == "/dev/null" || strings.HasPrefix(arg, "//") {
		return false
	}
	if eq := strings.IndexByte(arg, '='); eq > 0 {
		lhs := arg[:eq]
		if strings.HasPrefix(arg, "--") || validShellName(lhs) {
			return pathListHasUnmappedPOSIX(ctx, arg[eq+1:])
		}
	}
	if strings.HasPrefix(arg, "/") {
		return pathListHasUnmappedPOSIX(ctx, arg)
	}
	if strings.Contains(arg, "://") {
		return false
	}
	if len(arg) >= 3 && isASCIILetter(arg[0]) && arg[1] == ':' &&
		(arg[2] == '/' || arg[2] == '\\') {
		return false
	}
	if strings.HasPrefix(arg, "@") && strings.Contains(arg, "/") {
		return true
	}
	if strings.HasPrefix(arg, "-") && strings.Contains(arg, "/") {
		return true
	}
	for i := 1; i+1 < len(arg); i++ {
		if arg[i] == ':' && (arg[i+1] == '/' || arg[i+1] == '\\') {
			return true
		}
	}
	return false
}

func firstHostPOSIXArg(goos string, args []string, ctx pathContext) (string, bool) {
	if goos != "windows" {
		return "", false
	}
	for _, arg := range args {
		if argNeedsHostPOSIXPath(goos, arg, ctx) {
			return arg, true
		}
	}
	return "", false
}

func argsNeedHostPOSIXPath(goos string, args []string, ctx pathContext) bool {
	_, ok := firstHostPOSIXArg(goos, args, ctx)
	return ok
}

func windowsPathExts(pathext string) []string {
	if pathext == "" {
		pathext = ".com;.exe;.bat;.cmd"
	}
	var exts []string
	for _, ext := range strings.Split(strings.ToLower(pathext), ";") {
		ext = strings.TrimSpace(ext)
		if ext == "" {
			continue
		}
		if !strings.HasPrefix(ext, ".") {
			ext = "." + ext
		}
		exts = append(exts, ext)
	}
	if len(exts) == 0 {
		return []string{".com", ".exe", ".bat", ".cmd"}
	}
	return exts
}

func hasWindowsExecutableExtension(goos, path, pathext string) bool {
	if goos != "windows" {
		return true
	}
	lower := strings.ToLower(path)
	for _, ext := range windowsPathExts(pathext) {
		if strings.HasSuffix(lower, ext) {
			return true
		}
	}
	return false
}

func needsHostBashForFile(goos, path, pathext string, stat func(string) (os.FileInfo, error)) bool {
	if goos != "windows" {
		return false
	}
	if hasWindowsExecutableExtension(goos, path, pathext) {
		return false
	}
	info, err := stat(path)
	if err != nil || info.IsDir() {
		return false
	}
	return true
}

func shouldRunWithHostBash(goos, path, pathext string) bool {
	return needsHostBashForFile(goos, path, pathext, os.Stat)
}

func isAbsPathForOS(goos, path string) bool {
	if goos == "windows" {
		if len(path) >= 3 && isASCIILetter(path[0]) && path[1] == ':' &&
			(path[2] == '/' || path[2] == '\\') {
			return true
		}
	}
	return strings.HasPrefix(path, "/") || strings.HasPrefix(path, "\\")
}

func joinExecPath(dir, name string) string {
	if dir == "" || dir == "." {
		return name
	}
	dir = strings.TrimRight(dir, "/\\")
	if dir == "" {
		return "/" + name
	}
	return dir + "/" + name
}

func hasFileExtension(file string) bool {
	base := file
	if i := strings.LastIndexAny(base, `/\`); i >= 0 {
		base = base[i+1:]
	}
	dot := strings.LastIndexByte(base, '.')
	return dot > 0
}

func executableExists(path string) bool {
	info, err := os.Stat(path)
	return err == nil && !info.IsDir()
}

// findExecutableForOS resolves a command against a PATH value for the target
// OS. It also returns non-PATHEXT files so the caller can send shebang scripts
// to host bash on Windows.
func findExecutableForOS(goos, cwd, pathValue, file, pathext string, exists func(string) bool) (string, bool) {
	if file == "" {
		return "", false
	}
	if strings.ContainsAny(file, `/\`) || (goos == "windows" && isAbsPathForOS(goos, file)) {
		candidate := file
		if goos == "windows" && !isAbsPathForOS(goos, candidate) {
			candidate = joinExecPath(cwd, candidate)
		}
		if exists(candidate) {
			return candidate, true
		}
		if goos == "windows" && !hasFileExtension(file) {
			for _, ext := range windowsPathExts(pathext) {
				if candidate+ext != "" && exists(candidate+ext) {
					return candidate + ext, true
				}
			}
		}
		return "", false
	}
	for _, dir := range splitPathListForOS(goos, pathValue) {
		if dir == "" {
			dir = "."
		}
		candidate := joinExecPath(dir, file)
		if goos != "windows" || hasFileExtension(file) {
			if exists(candidate) {
				return candidate, true
			}
			continue
		}
		if exists(candidate) {
			return candidate, true
		}
		for _, ext := range windowsPathExts(pathext) {
			if candidate+ext != "" && exists(candidate+ext) {
				return candidate + ext, true
			}
		}
	}
	return "", false
}

func (s *shellRun) windowsScriptTarget(hc interp.HandlerContext, mapped []string) bool {
	if s.goos != "windows" || len(mapped) == 0 {
		return false
	}
	pathValue := convertPathListForOS(s.pathMap, hc.Env.Get("PATH").String())
	target, found := findExecutableForOS(s.goos, hc.Dir, pathValue, mapped[0], s.pathext, executableExists)
	if !found {
		return false
	}
	return needsHostBashForFile(s.goos, target, s.pathext, os.Stat)
}

func (s *shellRun) runBuiltinViaHostBash(ctx context.Context, args []string) error {
	if s.goos == "windows" {
		if _, wrapped := interp.HandlerCtx(ctx).Env.(pathEnv); !wrapped {
			ctx = withPathEnvContext(ctx, s.pathMap)
		}
	}
	hc := interp.HandlerCtx(ctx)
	if s.hostShell == "" {
		return interp.ExitStatus(127)
	}
	quoted := make([]string, len(args))
	for i, arg := range args {
		quoted[i] = shellQuote(arg)
	}
	cmd := exec.CommandContext(ctx, s.hostShell, "-c", strings.Join(quoted, " "))
	cmd.Dir = hc.Dir
	cmd.Env = exportedEnv(hc.Env)
	cmd.Stdin = hc.Stdin
	cmd.Stdout = hc.Stdout
	cmd.Stderr = hc.Stderr
	runErr := cmd.Run()
	if runErr == nil {
		return nil
	}
	var exitErr *exec.ExitError
	if errors.As(runErr, &exitErr) {
		code := clampExitCode(exitErr.ExitCode())
		if code < 0 {
			code = 1
		}
		return &rawExitError{code: code}
	}
	fmt.Fprintln(hc.Stderr, runErr)
	return interp.ExitStatus(127)
}

func (s *shellRun) runViaHostBash(ctx context.Context, args []string) error {
	if s.goos == "windows" {
		if _, wrapped := interp.HandlerCtx(ctx).Env.(pathEnv); !wrapped {
			ctx = withPathEnvContext(ctx, s.pathMap)
		}
	}
	hc := interp.HandlerCtx(ctx)
	if s.hostShell == "" {
		return interp.ExitStatus(127)
	}
	bashArgs := append([]string{"-c", `exec "$@"`, "--"}, args...)
	cmd := exec.CommandContext(ctx, s.hostShell, bashArgs...)
	cmd.Dir = hc.Dir
	cmd.Env = exportedEnv(hc.Env)
	cmd.Stdin = hc.Stdin
	cmd.Stdout = hc.Stdout
	cmd.Stderr = hc.Stderr
	runErr := cmd.Run()
	if runErr == nil {
		return nil
	}
	var exitErr *exec.ExitError
	if errors.As(runErr, &exitErr) {
		code := clampExitCode(exitErr.ExitCode())
		if code < 0 {
			code = 1
		}
		return &rawExitError{code: code}
	}
	fmt.Fprintln(hc.Stderr, runErr)
	return interp.ExitStatus(127)
}
