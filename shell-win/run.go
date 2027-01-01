package main

import (
	"context"
	"errors"
	"fmt"
	"io"
	"os"
	"os/exec"
	"path/filepath"
	"reflect"
	"runtime"
	"strconv"
	"strings"
	"sync"
	"time"

	"mvdan.cc/sh/v3/expand"
	"mvdan.cc/sh/v3/interp"
	"mvdan.cc/sh/v3/syntax"
)

const teeCap = 8192

const (
	sentinelBuiltin  = "__xade_builtin__"
	sentinelDecl     = "__xade_decl__"
	sentinelPwdW     = "__xade_pwd_w__"
	sentinelDetach   = "__xade_detach__"
	sentinelFunction = "__xade_function__"
)

type recordDisabledKey struct{}

func recordingDisabled(ctx context.Context) bool {
	disabled, _ := ctx.Value(recordDisabledKey{}).(bool)
	return disabled
}

type teeWriter struct {
	mu      sync.Mutex
	dst     io.Writer
	ring    []byte
	total   int64
	partial bool
}

func newTeeWriter(dst io.Writer) *teeWriter {
	return &teeWriter{dst: dst}
}

func (t *teeWriter) Write(p []byte) (int, error) {
	n, err := t.dst.Write(p)
	t.mu.Lock()
	if n > 0 {
		t.total += int64(n)
		t.ring = append(t.ring, p[:n]...)
		if len(t.ring) > 2*teeCap {
			t.ring = append([]byte(nil), t.ring[len(t.ring)-teeCap:]...)
		}
	}
	if err != nil {
		t.partial = true
	}
	t.mu.Unlock()
	return n, err
}

func (t *teeWriter) snapshot(done bool) (string, bool) {
	t.mu.Lock()
	defer t.mu.Unlock()
	ring := t.ring
	if len(ring) > teeCap {
		ring = ring[len(ring)-teeCap:]
	}
	cut := t.total > int64(len(ring)) || !done || t.partial
	return string(ring), cut
}

func sameWriter(a, b io.Writer) bool {
	if a == nil || b == nil {
		return a == nil && b == nil
	}
	ta := reflect.TypeOf(a)
	if ta != reflect.TypeOf(b) || !ta.Comparable() {
		return false
	}
	return a == b
}

type stageRec struct {
	cmd      string
	exit     *int
	out      *string
	cut      bool
	pipe     *pipeRec
	last     bool
	executed bool
	runs     int
}

type pipeRec struct {
	cwd      string
	stages   []*stageRec
	executed bool
}

type recorder struct {
	mu     sync.Mutex
	active bool
	slots  map[syntax.Pos]*stageRec
	pipes  []*pipeRec
}

func newRecorder(active bool) *recorder {
	return &recorder{active: active, slots: make(map[syntax.Pos]*stageRec)}
}

func (r *recorder) slot(pos syntax.Pos) *stageRec {
	r.mu.Lock()
	defer r.mu.Unlock()
	return r.slots[pos]
}

func (r *recorder) startStage(slot *stageRec, cwd string) {
	r.mu.Lock()
	defer r.mu.Unlock()
	slot.runs++
	slot.executed = true
	slot.pipe.executed = true
	if slot.pipe.cwd == "" {
		slot.pipe.cwd = cwd
	}
}

func (r *recorder) finishStage(slot *stageRec, exit *int, out *string, cut bool) {
	r.mu.Lock()
	defer r.mu.Unlock()
	if slot.runs == 1 && exit != nil {
		code := clampExitCode(*exit)
		slot.exit = &code
	} else {
		slot.exit = nil
	}
	if out != nil {
		value := *out
		slot.out = &value
	}
	slot.cut = cut
}

func (r *recorder) wirePipes() []wirePipe {
	r.mu.Lock()
	defer r.mu.Unlock()
	pipes := make([]wirePipe, 0)
	for _, pipe := range r.pipes {
		if !pipe.executed || len(pipe.stages) == 0 {
			continue
		}
		wirePipe := wirePipe{Cwd: pipe.cwd, Stages: make([]wireStage, 0, len(pipe.stages))}
		for _, stage := range pipe.stages {
			wire := wireStage{Cmd: stage.cmd, Cut: stage.cut}
			if stage.exit != nil {
				code := *stage.exit
				wire.Exit = &code
			}
			if stage.out != nil {
				text := *stage.out
				wire.Out = &text
			}
			wirePipe.Stages = append(wirePipe.Stages, wire)
		}
		pipes = append(pipes, wirePipe)
	}
	return pipes
}

func collectPipeStages(stmt *syntax.Stmt) []*syntax.Stmt {
	if bc, ok := stmt.Cmd.(*syntax.BinaryCmd); ok &&
		(bc.Op == syntax.Pipe || bc.Op == syntax.PipeAll) {
		return append(collectPipeStages(bc.X), collectPipeStages(bc.Y)...)
	}
	return []*syntax.Stmt{stmt}
}

func buildRecorder(file *syntax.File, source string, spans map[*syntax.Stmt]uint, active bool) *recorder {
	rec := newRecorder(active)
	if file == nil {
		return rec
	}
	syntax.Walk(file, func(node syntax.Node) bool {
		switch n := node.(type) {
		case *syntax.CmdSubst, *syntax.ProcSubst, *syntax.FuncDecl:
			return false
		case *syntax.Stmt:
			if n.Cmd == nil {
				return false
			}
			if bc, ok := n.Cmd.(*syntax.BinaryCmd); ok {
				switch bc.Op {
				case syntax.AndStmt, syntax.OrStmt:
					return true
				case syntax.Pipe, syntax.PipeAll:
				default:
					return true
				}
			} else if _, ok := n.Cmd.(*syntax.CallExpr); !ok {
				if _, ok := n.Cmd.(*syntax.DeclClause); !ok {
					// Compound commands contain pipelines of their own.
					return true
				}
			}
			stageStmts := collectPipeStages(n)
			if len(stageStmts) == 0 {
				return false
			}
			if len(stageStmts) == 1 {
				if call, ok := stageStmts[0].Cmd.(*syntax.CallExpr); ok && len(call.Args) > 0 {
					if call.Args[0].Lit() == sentinelDetach {
						return false
					}
				}
			}
			pipe := &pipeRec{}
			for i, stageStmt := range stageStmts {
				cmd := stmtSource(source, stageStmt, spans)
				if cmd == "" {
					continue
				}
				stage := &stageRec{cmd: cmd, pipe: pipe, last: i == len(stageStmts)-1}
				pipe.stages = append(pipe.stages, stage)
				if call, ok := stageStmt.Cmd.(*syntax.CallExpr); ok && len(call.Args) > 0 {
					rec.slots[call.Args[0].Pos()] = stage
				} else if call, ok := stageStmt.Cmd.(*syntax.CallExpr); ok {
					rec.slots[call.Pos()] = stage
				}
			}
			if len(pipe.stages) > 0 {
				rec.pipes = append(rec.pipes, pipe)
			}
			return false
		}
		return true
	})
	return rec
}

type runOptions struct {
	dir     string
	stdin   io.Reader
	stdout  io.Writer
	stderr  io.Writer
	env     *shellEnv
	exePath string
	goos    string
}

type nativeResult struct {
	exit  int
	cwd   string
	pipes []wirePipe
	start int64
	end   int64
}

type shellRun struct {
	recMu     sync.Mutex
	rec       *recorder
	mainRec   *recorder
	userRec   *recorder
	envelope  *envelope
	envList   []string
	exePath   string
	goos      string
	pathMap   pathContext
	hostShell string
	pathext   string
	funcMu    sync.Mutex
	functions map[string]bool
	rewriteMu sync.Mutex
	rewrites  map[string]string
}

func (s *shellRun) addFunctionNames(file *syntax.File) {
	if file == nil {
		return
	}
	s.funcMu.Lock()
	defer s.funcMu.Unlock()
	if s.functions == nil {
		s.functions = make(map[string]bool)
	}
	syntax.Walk(file, func(node syntax.Node) bool {
		if decl, ok := node.(*syntax.FuncDecl); ok && decl.Name != nil && decl.Name.Value != "" {
			s.functions[decl.Name.Value] = true
		}
		return true
	})
}

func (s *shellRun) addFunctionsFromText(text string) {
	file, err := parseScript(text, "bash")
	if err != nil {
		return
	}
	s.addFunctionNames(file)
}

func (s *shellRun) isShellFunction(name string) bool {
	s.funcMu.Lock()
	defer s.funcMu.Unlock()
	return s.functions[name]
}

func (s *shellRun) learnFunctionsFromSource(path, dir string) {
	if path == "" {
		return
	}
	mapped := s.pathMap.mapPath(path)
	if mapped == "" {
		return
	}
	if !filepath.IsAbs(mapped) && !isWindowsAbs(mapped) {
		mapped = filepath.Join(dir, mapped)
	}
	data, err := os.ReadFile(mapped)
	if err != nil {
		return
	}
	file, err := parseScript(string(data), mapped)
	if err != nil {
		return
	}
	s.addFunctionNames(file)
}

func isWindowsAbs(path string) bool {
	return len(path) >= 3 && isASCIILetter(path[0]) && path[1] == ':' &&
		(path[2] == '/' || path[2] == '\\')
}

func (s *shellRun) activeRecorder(ctx context.Context) *recorder {
	if recordingDisabled(ctx) {
		return nil
	}
	s.recMu.Lock()
	rec := s.rec
	s.recMu.Unlock()
	if rec == nil || !rec.active {
		return nil
	}
	return rec
}

func (s *shellRun) isMainRecorder() bool {
	s.recMu.Lock()
	defer s.recMu.Unlock()
	return s.rec == s.mainRec
}

func (s *shellRun) setRecorder(rec *recorder) {
	s.recMu.Lock()
	s.rec = rec
	s.recMu.Unlock()
}

func (s *shellRun) restoreRecorder(rec *recorder) {
	s.setRecorder(rec)
}

func (s *shellRun) callHandler(ctx context.Context, args []string) ([]string, error) {
	if len(args) == 0 {
		return args, nil
	}
	switch args[0] {
	case sentinelBuiltin, sentinelDecl, sentinelPwdW, sentinelDetach, sentinelFunction:
		return args, nil
	}
	if s.isShellFunction(args[0]) {
		if recordingDisabled(ctx) {
			return args, nil
		}
		wrapped := make([]string, 0, len(args)+1)
		wrapped = append(wrapped, sentinelFunction)
		wrapped = append(wrapped, args...)
		return wrapped, nil
	}
	if args[0] == "pwd" && hasWFlag(args[1:]) {
		wrapped := make([]string, 0, len(args))
		wrapped = append(wrapped, sentinelPwdW)
		wrapped = append(wrapped, args[1:]...)
		return wrapped, nil
	}
	if interp.IsBuiltin(args[0]) {
		wrapped := make([]string, 0, len(args)+1)
		wrapped = append(wrapped, sentinelBuiltin)
		wrapped = append(wrapped, args...)
		return wrapped, nil
	}
	return args, nil
}

func hasWFlag(args []string) bool {
	for _, arg := range args {
		if strings.HasPrefix(arg, "-") && strings.ContainsRune(arg, 'W') {
			return true
		}
	}
	return false
}

func (s *shellRun) spawnDetached(command, dir string) error {
	if command == "" {
		return nil
	}
	executable := s.exePath
	if executable == "" {
		executable, _ = os.Executable()
	}
	if executable == "" {
		return nil
	}
	cmd := exec.Command(executable, "-c", command)
	if dir != "" {
		cmd.Dir = dir
	}
	cmd.Env = s.envList
	cmd.Stdin = nil
	cmd.Stdout = nil
	cmd.Stderr = nil
	detachProcess(cmd)
	if err := cmd.Start(); err != nil {
		return nil
	}
	if cmd.Process != nil {
		_ = cmd.Process.Release()
	}
	return nil
}

func (s *shellRun) middleware(next interp.ExecHandlerFunc) interp.ExecHandlerFunc {
	return func(ctx context.Context, args []string) error {
		hc := interp.HandlerCtx(ctx)
		if len(args) == 3 && args[0] == sentinelBuiltin && args[1] == "eval" &&
			s.envelope != nil && !recordingDisabled(ctx) && s.isMainRecorder() &&
			args[2] == s.envelope.userCmd && s.userRec != nil {
			previous := s.mainRec
			s.setRecorder(s.userRec)
			defer s.restoreRecorder(previous)
			rewritten := rewriteClobberText(args[2])
			hc2 := interp.HandlerCtx(ctx)
			err := hc2.Builtin(ctx, []string{"eval", rewritten})
			if err != nil {
				err, _ = convertMiddlewareError(err)
			}
			return err
		}

		rec := s.activeRecorder(ctx)
		var slot *stageRec
		if rec != nil {
			slot = rec.slot(hc.Pos)
		}
		isSentinel := len(args) >= 1 && strings.HasPrefix(args[0], "__xade_")
		var tee *teeWriter
		if rec != nil && slot != nil && !slot.last && !isSentinel {
			tee = newTeeWriter(hc.Stdout)
			same := sameWriter(hc.Stdout, hc.Stderr)
			hc.Stdout = tee
			if same {
				hc.Stderr = tee
			}
			ctx = interp.WithHandlerContext(ctx, hc)
		}
		if rec != nil && slot != nil {
			rec.startStage(slot, hc.Dir)
		}

		var err error
		switch {
		case len(args) >= 1 && args[0] == sentinelBuiltin:
			original := append([]string(nil), args[1:]...)
			if len(original) == 0 {
				err = interp.Exit(1)
				break
			}
			name := original[0]
			if name == "exec" && len(original) > 1 {
				if handled, execErr := s.tryExec(ctx, original); handled {
					err = execErr
					break
				}
			}
			if name == "shopt" {
				err = s.runShopt(ctx, original)
				break
			}
			if name == "set" {
				err = s.runSet(ctx, original)
				break
			}
			if name == "cd" || name == "source" || name == "." || name == "test" || name == "[" {
				for i := 1; i < len(original); i++ {
					original[i] = s.pathMap.mapPath(original[i])
				}
			}
			if s.goos == "windows" && isPathBuiltin(name) {
				if arg, host := firstHostPOSIXArg(s.goos, original[1:], s.pathMap); host {
					if name == "test" || name == "[" {
						if s.hostShell != "" {
							err = s.runBuiltinViaHostBash(ctx, original)
							break
						}
					} else {
						fmt.Fprintf(
							interp.HandlerCtx(ctx).Stderr,
							"xade-shell: %s: cannot use unmapped POSIX path %q on Windows\n",
							name,
							arg,
						)
						err = interp.ExitStatus(1)
						break
					}
				}
			}
			innerCtx := ctx
			var rewriteKey string
			snapshotSource := false
			if name == "eval" {
				for i := 1; i < len(original); i++ {
					original[i] = rewriteClobberText(original[i])
				}
				s.addFunctionsFromText(strings.Join(original[1:], " "))
			}
			if name == "source" || name == "." {
				if len(original) > 1 {
					rewritten, changed, isSnapshot, key, ok := s.prepareSourceRewrite(original[1], hc.Dir)
					if ok {
						rewriteKey = key
						snapshotSource = isSnapshot
						if changed {
							s.storeSourceRewrite(key, rewritten)
							s.addFunctionsFromText(rewritten)
						} else {
							s.learnFunctionsFromSource(original[1], hc.Dir)
						}
					} else {
						snapshotSource = s.looksLikeSnapshotPath(original[1])
						s.learnFunctionsFromSource(original[1], hc.Dir)
					}
				}
			}
			if name == "source" || name == "." || name == "eval" {
				innerCtx = context.WithValue(ctx, recordDisabledKey{}, true)
			}
			if snapshotSource {
				innerCtx = context.WithValue(innerCtx, snapshotSourceKey{}, true)
			}
			hc2 := interp.HandlerCtx(innerCtx)
			err = hc2.Builtin(innerCtx, original)
			if rewriteKey != "" {
				s.clearSourceRewrite(rewriteKey)
			}
		case len(args) >= 1 && args[0] == sentinelDecl:
			text := ""
			if len(args) > 1 {
				text = args[1]
			}
			text = rewriteClobberText(text)
			if rewritten, changed := rewriteSourceAll(text); changed {
				text = rewritten
			}
			innerCtx := context.WithValue(ctx, recordDisabledKey{}, true)
			hc2 := interp.HandlerCtx(innerCtx)
			err = hc2.Builtin(innerCtx, []string{"eval", text})
		case len(args) >= 1 && args[0] == sentinelFunction:
			callArgs := args[1:]
			if len(callArgs) == 0 {
				err = interp.ExitStatus(1)
				break
			}
			quoted := make([]string, len(callArgs))
			for i, arg := range callArgs {
				quoted[i] = shellQuote(arg)
			}
			innerCtx := context.WithValue(ctx, recordDisabledKey{}, true)
			hc2 := interp.HandlerCtx(innerCtx)
			err = hc2.Builtin(innerCtx, []string{"eval", strings.Join(quoted, " ")})
		case len(args) >= 1 && args[0] == sentinelPwdW:
			physical := false
			for _, arg := range args[1:] {
				if strings.ContainsRune(arg, 'P') {
					physical = true
				}
			}
			dir := hc.Dir
			if physical {
				if resolved, resolveErr := filepath.EvalSymlinks(dir); resolveErr == nil {
					dir = resolved
				}
			}
			dir = strings.TrimPrefix(dir, `\\?\`)
			output := windowsDrivePath(s.pathMap.mapPath(dir)) + "\n"
			hcOut := interp.HandlerCtx(ctx)
			_, err = io.WriteString(hcOut.Stdout, output)
		case len(args) >= 1 && args[0] == sentinelDetach:
			command := ""
			if len(args) > 1 {
				command = args[1]
			}
			err = s.spawnDetached(command, hc.Dir)
		default:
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
			mapped := s.pathMap.mapPathArgs(args, noPathConv)
			execCtx := ctx
			if s.goos == "windows" {
				execCtx = withPathEnvContext(ctx, s.pathMap)
			}
			if s.goos == "windows" && !noPathConv && s.hostShell != "" &&
				(argsNeedHostPOSIXPath(s.goos, args, s.pathMap) ||
					s.windowsScriptTarget(hc, mapped)) {
				err = s.runViaHostBash(execCtx, args)
			} else {
				err = next(execCtx, mapped)
			}
		}

		var exitPtr *int
		if err == nil {
			if rec != nil && slot != nil {
				zero := 0
				exitPtr = &zero
			}
		} else {
			err, exitPtr = convertMiddlewareError(err)
		}
		if rec != nil && slot != nil {
			var outPtr *string
			cut := false
			if tee != nil {
				text, cut2 := tee.snapshot(true)
				outPtr = &text
				cut = cut2
			}
			rec.finishStage(slot, exitPtr, outPtr, cut)
		}
		return err
	}
}

func convertMiddlewareError(err error) (error, *int) {
	if err == nil {
		return nil, nil
	}
	if rawCode, raw := rawExitCode(err); raw {
		code := clampExitCode(rawCode)
		return exitStatusForCode(code), &code
	}
	if code, ok := brokenPipeExitCode(err); ok {
		code = clampExitCode(code)
		return exitStatusForCode(code), &code
	}
	if code, ok := exitCodeFromErr(err); ok {
		code = clampExitCode(code)
		return err, &code
	}
	return err, nil
}

func shellQuote(text string) string {
	return "'" + strings.ReplaceAll(text, "'", "'\\''") + "'"
}

type memoryFile struct {
	io.Reader
}

func (memoryFile) Write([]byte) (int, error) { return 0, os.ErrInvalid }
func (memoryFile) Close() error              { return nil }

func (s *shellRun) openHandler(ctx context.Context, path string, flag int, perm os.FileMode) (io.ReadWriteCloser, error) {
	hc := interp.HandlerCtx(ctx)
	readOnly := flag&(os.O_WRONLY|os.O_RDWR|os.O_CREATE|os.O_TRUNC|os.O_APPEND) == 0
	if readOnly {
		if content, ok := s.lookupSourceRewrite(s.mappedOpenPath(path, hc.Dir)); ok {
			return memoryFile{Reader: strings.NewReader(content)}, nil
		}
	}
	if s.goos == "windows" && path == "/dev/null" {
		path = "NUL"
		flag &^= os.O_TRUNC
	} else {
		path = s.mappedOpenPath(path, hc.Dir)
	}
	return os.OpenFile(path, flag, perm)
}

func (s *shellRun) readDirHandler(ctx context.Context, path string) ([]os.DirEntry, error) {
	path = s.pathMap.mapPath(path)
	if path != "" && !filepath.IsAbs(path) {
		hc := interp.HandlerCtx(ctx)
		path = filepath.Join(hc.Dir, path)
		path = s.pathMap.mapPath(path)
	}
	return os.ReadDir(path)
}

func (s *shellRun) statHandler(_ context.Context, name string, followSymlinks bool) (os.FileInfo, error) {
	name = s.pathMap.mapPath(name)
	if followSymlinks {
		return os.Stat(name)
	}
	return os.Lstat(name)
}

func fileHasShebang(path string) bool {
	file, err := os.Open(path)
	if err != nil {
		return false
	}
	defer file.Close()
	var head [2]byte
	n, err := file.Read(head[:])
	return (err == nil || n == 2) && n == 2 && head[0] == '#' && head[1] == '!'
}

func (s *shellRun) accessHandler(ctx context.Context, name string, mode interp.AccessMode) error {
	name = s.pathMap.mapPath(name)
	if s.goos != "windows" {
		return interp.DefaultAccessHandler()(ctx, name, mode)
	}
	info, err := os.Stat(name)
	if err != nil {
		return err
	}
	perm := info.Mode()
	if mode&interp.AccessRead != 0 && perm&0o400 == 0 {
		return fmt.Errorf("file is not readable")
	}
	if mode&interp.AccessWrite != 0 && perm&0o200 == 0 {
		return fmt.Errorf("file is not writable")
	}
	if mode&interp.AccessExec != 0 {
		if info.IsDir() || hasWindowsExecutableExtension(s.goos, name, s.pathext) || fileHasShebang(name) {
			return nil
		}
		return fmt.Errorf("file is not executable")
	}
	return nil
}

func exitCodeFromErr(err error) (int, bool) {
	if err == nil {
		return 0, true
	}
	var exitErr *interp.ExitError
	if errors.As(err, &exitErr) {
		return exitErr.Status(), true
	}
	var status interp.ExitStatus
	if errors.As(err, &status) {
		return int(status), true
	}
	const prefix = "builtin exit status "
	if strings.HasPrefix(err.Error(), prefix) {
		if code, parseErr := strconv.Atoi(strings.TrimSpace(strings.TrimPrefix(err.Error(), prefix))); parseErr == nil {
			return code, true
		}
	}
	return 0, false
}

func exitCodeTop(err error, stderr io.Writer) int {
	if err == nil {
		return 0
	}
	if code, ok := exitCodeFromErr(err); ok {
		return code
	}
	if stderr != nil {
		fmt.Fprintln(stderr, err)
	}
	return 1
}

func runMvdan(action action, opts runOptions) nativeResult {
	stdin := opts.stdin
	if stdin == nil {
		stdin = os.Stdin
	}
	stdout := opts.stdout
	if stdout == nil {
		stdout = os.Stdout
	}
	stderr := opts.stderr
	if stderr == nil {
		stderr = os.Stderr
	}
	dir := opts.dir
	if dir == "" {
		dir, _ = os.Getwd()
	}
	goos := opts.goos
	if goos == "" {
		goos = runtime.GOOS
	}
	env := opts.env
	if env == nil {
		env = cleanEnvironmentForOS(goos, os.Environ(), opts.exePath)
	}

	mainRec := newRecorder(action.kind != actionMvdanEnvelope)
	var userRec *recorder
	if action.kind == actionMvdanEnvelope {
		if action.userFile != nil {
			userSpans := collectStmtSpans(action.userFile)
			userSource := ""
			if action.envelope != nil {
				userSource = action.envelope.userCmd
			}
			userRec = buildRecorder(action.userFile, userSource, userSpans, true)
		} else {
			userRec = newRecorder(true)
		}
	}

	file := action.file
	if file != nil {
		if action.kind == actionMvdan {
			spans := collectStmtSpans(file)
			transformAST(file, action.script, sentinelDecl)
			transformBackground(file, action.script, spans, sentinelDetach)
			mainRec = buildRecorder(file, action.script, spans, true)
		} else {
			transformAST(file, action.script, sentinelDecl)
		}
		if env.HostShell != "" {
			file.Name = env.HostShell
		} else {
			file.Name = "bash"
		}
	}

	pathext, _ := envLookupFor(goos, env.Cleaned, "PATHEXT")
	shell := &shellRun{
		rec:       mainRec,
		mainRec:   mainRec,
		userRec:   userRec,
		envelope:  action.envelope,
		envList:   env.Cleaned,
		exePath:   opts.exePath,
		goos:      goos,
		pathMap:   env.pathContext(goos),
		hostShell: env.HostShell,
		pathext:   pathext,
		functions: make(map[string]bool),
	}
	shell.addFunctionNames(file)
	if action.userFile != nil {
		shell.addFunctionNames(action.userFile)
	}

	runnerEnv := withDefaultShellOSType(expand.ListEnviron(env.Cleaned...), goos)
	runner, err := interp.New(
		interp.Env(runnerEnv),
		interp.Dir(dir),
		interp.StdIO(stdin, stdout, stderr),
		interp.ExecHandlers(shell.middleware),
		interp.CallHandler(shell.callHandler),
		interp.OpenHandler(shell.openHandler),
		interp.ReadDirHandler2(shell.readDirHandler),
		interp.StatHandler(shell.statHandler),
		interp.AccessHandler(shell.accessHandler),
	)
	if err != nil {
		if stderr != nil {
			fmt.Fprintln(stderr, err)
		}
		return nativeResult{exit: 1, cwd: dir, pipes: []wirePipe{}, start: time.Now().UnixMilli(), end: time.Now().UnixMilli()}
	}

	start := time.Now().UnixMilli()
	runErr := runner.Run(context.Background(), file)
	end := time.Now().UnixMilli()
	exit := exitCodeTop(runErr, stderr)
	cwd := runner.Dir
	if cwd == "" {
		cwd = dir
	}
	recordRec := mainRec
	if action.kind == actionMvdanEnvelope {
		recordRec = userRec
	}
	var pipes []wirePipe
	if recordRec != nil {
		pipes = recordRec.wirePipes()
	}
	if pipes == nil {
		pipes = []wirePipe{}
	}
	return nativeResult{exit: exit, cwd: cwd, pipes: pipes, start: start, end: end}
}

func runHost(hostShell string, args []string, recordCmd string, opts runOptions) nativeResult {
	start := time.Now().UnixMilli()
	dir := opts.dir
	if dir == "" {
		dir, _ = os.Getwd()
	}
	stdout := opts.stdout
	if stdout == nil {
		stdout = os.Stdout
	}
	stderr := opts.stderr
	if stderr == nil {
		stderr = os.Stderr
	}
	stdin := opts.stdin
	if stdin == nil {
		stdin = os.Stdin
	}
	goos := opts.goos
	if goos == "" {
		goos = runtime.GOOS
	}
	env := opts.env
	if env == nil {
		env = cleanEnvironmentForOS(goos, os.Environ(), opts.exePath)
	}
	cmd := exec.Command(hostShell, args...)
	cmd.Dir = dir
	cmd.Env = env.Cleaned
	cmd.Stdin = stdin
	cmd.Stdout = stdout
	cmd.Stderr = stderr
	runErr := cmd.Run()
	end := time.Now().UnixMilli()
	exit := 0
	if runErr != nil {
		var exitErr *exec.ExitError
		if errors.As(runErr, &exitErr) {
			exit = clampExitCode(exitErr.ExitCode())
			if exit < 0 {
				exit = 1
			}
		} else {
			fmt.Fprintln(stderr, runErr)
			exit = 127
		}
	}
	return nativeResult{exit: exit, cwd: dir, pipes: []wirePipe{}, start: start, end: end}
}
