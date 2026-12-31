package main

import (
	"bytes"
	"context"
	"fmt"
	"math"
	"os"
	"os/exec"
	"path/filepath"
	"strings"
	"syscall"
	"testing"

	"mvdan.cc/sh/v3/expand"
	"mvdan.cc/sh/v3/interp"
)

func TestReviewBrokenPipeTeeRecordsStageExit(t *testing.T) {
	if _, err := exec.LookPath("python3"); err != nil {
		t.Skip("no python3")
	}
	dir := t.TempDir()
	script := `python3 -c 'import sys,os
try:
 while True:
  sys.stdout.write("line\n"); sys.stdout.flush()
except BrokenPipeError:
 os._exit(0)' | head -1`
	exit, stdout, stderr, result := executeForTest(t, dir, script)
	if exit != 0 || stdout != "line\n" || stderr != "" {
		t.Fatalf("exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}
	if len(result.pipes) != 1 || len(result.pipes[0].Stages) != 2 {
		t.Fatalf("pipes = %#v", result.pipes)
	}
	stage := result.pipes[0].Stages[0]
	if stage.Exit == nil {
		t.Fatalf("broken pipe stage recorded null exit")
	}
	if *stage.Exit != 141 {
		t.Fatalf("broken pipe stage exit = %d, want 141", *stage.Exit)
	}
	if !stage.Cut {
		t.Fatalf("broken pipe stage should be cut")
	}
	wrappedPipe := fmt.Errorf("write: %w", syscall.EPIPE)
	if got, ok := brokenPipeExitCode(wrappedPipe); !ok || got != 141 {
		t.Fatalf("brokenPipeExitCode(EPIPE) = %d, %v", got, ok)
	}
	if _, ok := brokenPipeExitCode(os.ErrNotExist); ok {
		t.Fatalf("unrelated error treated as broken pipe")
	}
}

func TestReviewUnknownExitStaysNull(t *testing.T) {
	rec := newRecorder(true)
	pipe := &pipeRec{}
	slot := &stageRec{cmd: "cmd", pipe: pipe, last: true}
	pipe.stages = append(pipe.stages, slot)
	rec.pipes = append(rec.pipes, pipe)
	rec.startStage(slot, "/w")
	rec.finishStage(slot, nil, nil, false)
	pipeStages := rec.wirePipes()
	if len(pipeStages) != 1 || len(pipeStages[0].Stages) != 1 {
		t.Fatalf("pipes = %#v", pipeStages)
	}
	if pipeStages[0].Stages[0].Exit != nil {
		t.Fatalf("unknown exit = %v, want null", pipeStages[0].Stages[0].Exit)
	}
}

func TestReviewUnsupportedBashFeaturesUseHost(t *testing.T) {
	dir := t.TempDir()
	env := testEnvironment(t, dir)
	env.HostShell = "/bin/bash"
	scripts := []string{
		"echo ${PIPESTATUS[0]}",
		"ulimit -n",
		"printf -v x hi",
		"echo $BASH_VERSION",
	}
	for _, script := range scripts {
		act, err := classifyInvocation([]string{"-c", script}, env)
		if err != nil {
			t.Fatalf("classify %q: %v", script, err)
		}
		if act.kind != actionHost {
			t.Fatalf("%q kind = %v, want host", script, act.kind)
		}
	}
	act, err := classifyInvocation([]string{"-c", "echo PIPESTATUS"}, env)
	if err != nil {
		t.Fatal(err)
	}
	if act.kind != actionMvdan {
		t.Fatalf("literal PIPESTATUS routed away from mvdan: %v", act.kind)
	}

	for _, extra := range []string{"BASH_ENV=/tmp/env.sh", "BASH_FUNC_f%%=() { echo hi; }"} {
		env := cleanEnvironment(append([]string{"PATH=/usr/bin"}, extra), filepath.Join(dir, "xade-shell.exe"))
		env.HostShell = "/bin/bash"
		act, err := classifyInvocation([]string{"-c", "echo hi"}, env)
		if err != nil {
			t.Fatal(err)
		}
		if act.kind != actionHost {
			t.Fatalf("%s kind = %v, want host", extra, act.kind)
		}
		if extra[0] == 'B' {
			if strings.HasPrefix(extra, "BASH_ENV") && !env.HasBashEnv {
				t.Fatalf("BASH_ENV not detected")
			}
			if strings.HasPrefix(extra, "BASH_FUNC_") && !env.HasExportedFunction {
				t.Fatalf("exported function not detected")
			}
		}
	}
}

func TestReviewSnapshotFunctionDoesNotOverwriteUserSlot(t *testing.T) {
	dir := t.TempDir()
	snapshot := filepath.Join(dir, "snap.sh")
	// Both the snapshot function body and the user command's `f` stage start
	// at offset 5, line 1, column 6.
	if err := os.WriteFile(snapshot, []byte("f(){ echo bad; }\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	cwdFile := filepath.Join(dir, "cwd")
	userCmd := "x=1; f | cat"
	script := "source " + snapshot + " && eval " + quoteSingle(userCmd) + " < /dev/null && pwd -P >| " + cwdFile
	exit, stdout, stderr, result := executeForTest(t, dir, script)
	if exit != 0 || stdout != "bad\n" || stderr != "" {
		t.Fatalf("exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}
	if len(result.pipes) != 1 || len(result.pipes[0].Stages) != 2 {
		t.Fatalf("pipes = %#v", result.pipes)
	}
	stages := result.pipes[0].Stages
	if stages[0].Cmd != "f" || stages[1].Cmd != "cat" {
		t.Fatalf("stage cmds = %q, %q; snapshot body overwrote user slot", stages[0].Cmd, stages[1].Cmd)
	}
}

func TestReviewLoopRepeatedSlotHasNullExit(t *testing.T) {
	dir := t.TempDir()
	env := testEnvironment(t, dir)
	if env.HostShell != "" {
		t.Fatalf("expected no host shell, got %q", env.HostShell)
	}
	act, err := classifyInvocation([]string{"-c", "for i in 1 2; do echo hi; done"}, env)
	if err != nil {
		t.Fatal(err)
	}
	var stdout, stderr bytes.Buffer
	result := runMvdan(act, runOptions{
		dir: dir, stdin: strings.NewReader(""), stdout: &stdout, stderr: &stderr, env: env,
	})
	if result.exit != 0 || stdout.String() != "hi\nhi\n" || stderr.Len() != 0 {
		t.Fatalf("exit=%d stdout=%q stderr=%q", result.exit, stdout.String(), stderr.String())
	}
	found := false
	for _, pipe := range result.pipes {
		for _, stage := range pipe.Stages {
			if stage.Cmd == "echo hi" {
				found = true
				if stage.Exit != nil {
					t.Fatalf("looped stage exit = %v, want null", *stage.Exit)
				}
			}
		}
	}
	if !found {
		t.Fatalf("looped stage not recorded: %#v", result.pipes)
	}
}

func TestReviewRewriteClobberHeredocKeepsBody(t *testing.T) {
	src := "cat >| out <<'EOF'\nkeep >| literal\nEOF\necho body >| second\n"
	got := rewriteClobberText(src)
	if len(got) != len(src) {
		t.Fatalf("length changed: %d -> %d", len(src), len(got))
	}
	if !strings.Contains(got, "cat >  out <<'EOF'") {
		t.Fatalf("redirect not rewritten: %q", got)
	}
	if !strings.Contains(got, "keep >| literal") {
		t.Fatalf("heredoc body corrupted: %q", got)
	}
	if !strings.Contains(got, "echo body >  second") {
		t.Fatalf("second redirect not rewritten: %q", got)
	}
	bodyOnly := "cat <<'EOF'\nkeep >| literal\nEOF\n"
	if got := rewriteClobberText(bodyOnly); got != bodyOnly {
		t.Fatalf("body-only heredoc changed: %q", got)
	}
}

func TestReviewHeredocStageTextAndFlatAssignment(t *testing.T) {
	dir := t.TempDir()
	script := "cat <<X | tail -1\nhello\nX\n"
	exit, stdout, stderr, result := executeForTest(t, dir, script)
	if exit != 0 || stdout != "hello\n" || stderr != "" {
		t.Fatalf("exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}
	if len(result.pipes) != 1 || len(result.pipes[0].Stages) != 2 {
		t.Fatalf("pipes = %#v", result.pipes)
	}
	stage0 := result.pipes[0].Stages[0]
	if stage0.Cmd != "cat <<X" {
		t.Fatalf("heredoc stage cmd = %q, want %q", stage0.Cmd, "cat <<X")
	}
	if strings.Contains(stage0.Cmd, "hello") {
		t.Fatalf("stage cmd included heredoc body: %q", stage0.Cmd)
	}

	env := testEnvironment(t, dir)
	env.HostShell = "/bin/bash"
	flat := `S=/tmp; printf '%s\n' "$S" | cat`
	act, err := classifyInvocation([]string{"-c", flat}, env)
	if err != nil {
		t.Fatal(err)
	}
	if act.kind != actionMvdan {
		t.Fatalf("assignment-only prefix kind = %v, want mvdan", act.kind)
	}
	exit, stdout, stderr, _ = executeForTest(t, dir, flat)
	if exit != 0 || stdout != "/tmp\n" || stderr != "" {
		t.Fatalf("assignment prefix exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}
}

func TestReviewBuiltinNonFinalStageHasNullOutput(t *testing.T) {
	dir := t.TempDir()
	exit, stdout, stderr, result := executeForTest(t, dir, "echo hi | cat")
	if exit != 0 || stdout != "hi\n" || stderr != "" {
		t.Fatalf("exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}
	if len(result.pipes) != 1 || len(result.pipes[0].Stages) != 2 {
		t.Fatalf("pipes = %#v", result.pipes)
	}
	first := result.pipes[0].Stages[0]
	if first.Cmd != "echo hi" {
		t.Fatalf("first cmd = %q", first.Cmd)
	}
	if first.Out != nil {
		t.Fatalf("builtin non-final out = %q, want null", *first.Out)
	}
}

func TestReviewWindowsPathAndPATHConversion(t *testing.T) {
	ctx := pathContext{
		goos:    "windows",
		tempDir: `C:\Users\me\AppData\Local\Temp`,
		gitRoot: `C:\Program Files\Git`,
	}
	mapping := map[string]string{
		"/tmp/snap.sh":    "C:/Users/me/AppData/Local/Temp/snap.sh",
		"/tmp":            "C:/Users/me/AppData/Local/Temp",
		"//c":             "/c",
		"//F":             "/F",
		"//c/Users/me":    "//c/Users/me",
		"/c/Users/me":     "C:/Users/me",
		"/dev/null":       "NUL",
		"/usr/bin":        "C:/Program Files/Git/usr/bin",
		"/mingw64/bin":    "C:/Program Files/Git/mingw64/bin",
		"/opt/not/mapped": "/opt/not/mapped",
		"/bin/sh":         "C:/Program Files/Git/usr/bin/sh",
	}
	for input, want := range mapping {
		if got := ctx.mapPath(input); got != want {
			t.Fatalf("mapPath(%q) = %q, want %q", input, got, want)
		}
	}
	path := "/usr/bin:/mingw64/bin:/c/Tools:/tmp/bin"
	wantPath := "C:/Program Files/Git/usr/bin;C:/Program Files/Git/mingw64/bin;C:/Tools;C:/Users/me/AppData/Local/Temp/bin"
	if got := convertPathListForOS(ctx, path); got != wantPath {
		t.Fatalf("convertPathList = %q, want %q", got, wantPath)
	}
	mixed := map[string]string{
		"/c/Users/me/.cargo/bin:C:/a;C:/b": "C:/Users/me/.cargo/bin;C:/a;C:/b",
		"C:/a;C:/b:/c/x":                   "C:/a;C:/b;C:/x",
	}
	for input, want := range mixed {
		if got := convertPathListForOS(ctx, input); got != want {
			t.Fatalf("convertPathList(%q) = %q, want %q", input, got, want)
		}
	}
	rawPath := "C:/Windows:/usr/bin"
	if parts := splitPathListForOS("windows", rawPath); len(parts) != 2 || parts[0] != "C:/Windows" || parts[1] != "/usr/bin" {
		t.Fatalf("splitPathList = %#v", parts)
	}
	if root := gitBashRoot(`C:\Program Files\Git\usr\bin\bash.exe`); root != "C:/Program Files/Git" {
		t.Fatalf("gitBashRoot = %q", root)
	}

	env := pathEnv{
		base: expand.ListEnviron(
			`PATH=/usr/bin:/mingw64/bin`,
			`OTHER=1`,
		),
		ctx: ctx,
	}
	if got := env.Get("PATH").String(); got != "C:/Program Files/Git/usr/bin;C:/Program Files/Git/mingw64/bin" {
		t.Fatalf("pathEnv Get(PATH) = %q", got)
	}
	var eachPath string
	env.Each(func(name string, vr expand.Variable) bool {
		if name == "PATH" {
			eachPath = vr.String()
		}
		return true
	})
	if eachPath != "C:/Program Files/Git/usr/bin;C:/Program Files/Git/mingw64/bin" {
		t.Fatalf("pathEnv Each PATH = %q", eachPath)
	}
	entries := exportedEnv(env)
	childPath, ok := envLookupFor("windows", entries, "PATH")
	if !ok || childPath != "C:/Program Files/Git/usr/bin;C:/Program Files/Git/mingw64/bin" {
		t.Fatalf("child env PATH = %q, ok=%v", childPath, ok)
	}

	// A POSIX /usr/bin PATH entry resolves through the Git root for lookup too.
	root := t.TempDir()
	binDir := filepath.Join(root, "usr", "bin")
	if err := os.MkdirAll(binDir, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.WriteFile(filepath.Join(binDir, "tool.exe"), []byte("MZ"), 0o755); err != nil {
		t.Fatal(err)
	}
	rootCtx := pathContext{goos: "windows", tempDir: root, gitRoot: root}
	lookupPath := convertPathListForOS(rootCtx, "/usr/bin")
	tool, found := findExecutableForOS("windows", root, lookupPath, "tool", ".EXE", executableExists)
	if !found || filepath.Base(tool) != "tool.exe" {
		t.Fatalf("git-root PATH lookup = %q, %v (path %q)", tool, found, lookupPath)
	}
}

func TestReviewWindowsArgConversionAndNoPathConv(t *testing.T) {
	temp := "C:/Temp"
	root := "C:/Git"
	args := []string{
		"cat",
		"/c/Users/me/x",
		"--out=/c/x",
		"/dev/null",
		"//c",
		"//F",
		"//c/foo",
		"PREFIX=/c/foo",
		"PREFIX=/c/a:/c/b",
		"/c/a:/c/b",
		"-I/c/inc",
		"@/c/rsp",
	}
	mapped := mapPathArgsForOS("windows", args, temp, root, false)
	want := []string{
		"cat",
		"C:/Users/me/x",
		"--out=C:/x",
		"NUL",
		"/c",
		"/F",
		"//c/foo",
		"PREFIX=C:/foo",
		"PREFIX=C:/a;C:/b",
		"C:/a;C:/b",
		"-I/c/inc",
		"@/c/rsp",
	}
	for i := range want {
		if mapped[i] != want[i] {
			t.Fatalf("mapped[%d] = %q, want %q (all %#v)", i, mapped[i], want[i], mapped)
		}
	}
	ctx := pathContext{goos: "windows", tempDir: temp, gitRoot: root}
	for arg, host := range map[string]bool{
		"-I/c/inc":         true,
		"@/c/rsp":          true,
		"PREFIX=/c/foo":    false,
		"PREFIX=/c/a:/c/b": false,
		"/c/a:/c/b":        false,
		"//c/foo":          false,
		"//c":              false,
		"/api/users":       true,
	} {
		if got := argNeedsHostPOSIXPath("windows", arg, ctx); got != host {
			t.Fatalf("argNeedsHostPOSIXPath(%q) = %v, want %v", arg, got, host)
		}
	}
	unchanged := mapPathArgsForOS("windows", args, temp, root, true)
	for i := range args {
		if unchanged[i] != args[i] {
			t.Fatalf("MSYS_NO_PATHCONV mapped arg %d: %q", i, unchanged[i])
		}
	}
	if clampExitCode(0xC0000005) != math.MaxInt32 {
		t.Fatalf("clampExitCode = %d", clampExitCode(0xC0000005))
	}
	if clampExitCode(7) != 7 {
		t.Fatalf("clampExitCode(7) = %d", clampExitCode(7))
	}
	if exitStatusForCode(256) == 0 || exitStatusForCode(0) != 0 {
		t.Fatalf("exitStatusForCode(256)=%d, (0)=%d", exitStatusForCode(256), exitStatusForCode(0))
	}
	if code, ok := rawExitCode(&rawExitError{code: 256}); !ok || code != 256 {
		t.Fatalf("rawExitCode = %d, %v", code, ok)
	}
}

func TestReviewWindowsExecLookupAndScriptRules(t *testing.T) {
	dir := t.TempDir()
	for _, name := range []string{"tool.exe", "gradlew", "script.sh"} {
		if err := os.WriteFile(filepath.Join(dir, name), []byte("#!/bin/sh\n"), 0o755); err != nil {
			t.Fatal(err)
		}
	}
	pathext := ".COM;.EXE;.BAT;.CMD"
	exe, found := findExecutableForOS("windows", dir, dir, "tool", pathext, executableExists)
	if !found || filepath.Base(exe) != "tool.exe" {
		t.Fatalf("tool lookup = %q, %v", exe, found)
	}
	if shouldRunWithHostBash("windows", exe, pathext) {
		t.Fatalf(".exe should not be sent to host bash")
	}
	script, found := findExecutableForOS("windows", dir, dir, "gradlew", pathext, executableExists)
	if !found || filepath.Base(script) != "gradlew" {
		t.Fatalf("gradlew lookup = %q, %v", script, found)
	}
	if !shouldRunWithHostBash("windows", script, pathext) {
		t.Fatalf("extensionless gradlew should run via host bash")
	}
	direct, found := findExecutableForOS("windows", dir, "", "./gradlew", pathext, executableExists)
	if !found || !shouldRunWithHostBash("windows", direct, pathext) {
		t.Fatalf("direct ./gradlew = %q, %v", direct, found)
	}
	shScript, found := findExecutableForOS("windows", dir, dir, "script.sh", pathext, executableExists)
	if !found || !shouldRunWithHostBash("windows", shScript, pathext) {
		t.Fatalf("script.sh = %q, %v", shScript, found)
	}
	if _, found := findExecutableForOS("windows", dir, dir, "missing", pathext, executableExists); found {
		t.Fatalf("missing command found")
	}
	shell := &shellRun{goos: "windows", pathMap: pathContext{goos: "windows"}, pathext: pathext}
	hc := interp.HandlerContext{Env: expand.ListEnviron("PATH=" + dir), Dir: dir}
	if !shell.windowsScriptTarget(hc, []string{"./gradlew"}) {
		t.Fatalf("./gradlew should be sent to host bash")
	}
	if shell.windowsScriptTarget(hc, []string{"./tool.exe"}) {
		t.Fatalf("./tool.exe should not be sent to host bash")
	}
}

func TestReviewWindowsUnmappedPOSIXPathsGoToHost(t *testing.T) {
	dir := t.TempDir()
	env := testEnvironment(t, dir, "TEMP=C:/Users/me/Temp")
	env.HostShell = "C:/Program Files/Git/bin/bash.exe"
	hostScripts := []string{
		"cat > /opt/x",
		"cd /etc && echo hi",
		"[ -f /home/x ] && echo yes",
	}
	for _, script := range hostScripts {
		act, err := classifyInvocationForOS("windows", []string{"-c", script}, env)
		if err != nil {
			t.Fatal(err)
		}
		if act.kind != actionHost {
			t.Fatalf("%q kind = %v, want host", script, act.kind)
		}
	}
	localScripts := []string{
		"cat /opt/x",
		"cat --out=/opt/x",
		"cat /tmp/x",
		"cat /c/Users/me/x",
		"cat /usr/bin/env",
		"cat /dev/null",
		"npm test 2>&1 | grep -v '/api/' | tail",
		"sed -n '/fail/p' x | tail",
		"cat > /tmp/x",
		"cd /c/Users/me && echo hi",
		"[ -f /c/Users/me ] && echo yes",
	}
	for _, script := range localScripts {
		act, err := classifyInvocationForOS("windows", []string{"-c", script}, env)
		if err != nil {
			t.Fatal(err)
		}
		if act.kind != actionMvdan {
			t.Fatalf("%q kind = %v, want mvdan", script, act.kind)
		}
	}
	noConv := testEnvironment(t, dir, "TEMP=C:/Users/me/Temp", "MSYS_NO_PATHCONV=1")
	noConv.HostShell = env.HostShell
	act, err := classifyInvocationForOS("windows", []string{"-c", "cat /opt/x"}, noConv)
	if err != nil {
		t.Fatal(err)
	}
	if act.kind != actionMvdan {
		t.Fatalf("MSYS_NO_PATHCONV script kind = %v, want mvdan", act.kind)
	}

	shell := &shellRun{goos: "windows", hostShell: "/bin/bash", pathMap: pathContext{goos: "windows"}}
	var stdout, stderr bytes.Buffer
	ctx := interp.WithHandlerContext(context.Background(), interp.HandlerContext{
		Env:    expand.ListEnviron("PATH=" + os.Getenv("PATH")),
		Dir:    dir,
		Stdin:  strings.NewReader(""),
		Stdout: &stdout,
		Stderr: &stderr,
	})
	if err := shell.runViaHostBash(ctx, []string{"/bin/echo", "host-fallback", "/opt/x"}); err != nil {
		t.Fatalf("runViaHostBash: %v", err)
	}
	if stdout.String() != "host-fallback /opt/x\n" {
		t.Fatalf("host fallback output = %q", stdout.String())
	}
}

func TestReviewClaudeCasePatternEnvelopeStaysNative(t *testing.T) {
	dir := t.TempDir()
	env := testEnvironment(t, dir, "TEMP=C:/Users/me/Temp")
	env.HostShell = `C:\Program Files\Git\bin\bash.exe`
	script := "source /c/U/s.sh 2>/dev/null || true && eval 'cargo test 2>&1 | tail -5' < /dev/null && { case ${PWD-} in /?|/?/*|//*) false;; esac && pwd -PW 2>/dev/null >| /c/U/T/cwd; }"
	act, err := classifyInvocationForOS("windows", []string{"-c", script}, env)
	if err != nil {
		t.Fatal(err)
	}
	if act.kind != actionMvdanEnvelope {
		t.Fatalf("kind = %v, want mvdan envelope", act.kind)
	}
	if act.recordCmd != "cargo test 2>&1 | tail -5" {
		t.Fatalf("recordCmd = %q", act.recordCmd)
	}
}

func TestReviewRunViaHostBashUsesConvertedPATH(t *testing.T) {
	root := t.TempDir()
	shell := &shellRun{
		goos:      "windows",
		hostShell: "/bin/bash",
		pathMap: pathContext{
			goos:    "windows",
			tempDir: root,
			gitRoot: root,
		},
	}
	var stdout, stderr bytes.Buffer
	ctx := interp.WithHandlerContext(context.Background(), interp.HandlerContext{
		Env:    expand.ListEnviron("PATH=/usr/bin:/mingw64/bin"),
		Dir:    root,
		Stdin:  strings.NewReader(""),
		Stdout: &stdout,
		Stderr: &stderr,
	})
	if err := shell.runViaHostBash(ctx, []string{"/bin/sh", "-c", `printf %s "$PATH"`}); err != nil {
		t.Fatalf("runViaHostBash: %v", err)
	}
	want := convertPathListForOS(shell.pathMap, "/usr/bin:/mingw64/bin")
	if stdout.String() != want {
		t.Fatalf("host bash PATH = %q, want %q", stdout.String(), want)
	}
}

func TestReviewMiddlewareConvertsErrorsWithoutRecording(t *testing.T) {
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "s.sh"), []byte("ls /opt/nope\necho in-source\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	cases := []struct {
		script string
		want   string
	}{
		{"ls /opt/nope; echo AFTER", "AFTER\n"},
		{"f(){ ls /opt/nope; }; f; echo AFTER", "AFTER\n"},
		{"eval 'ls /opt/nope'; echo AFTER", "AFTER\n"},
		{". ./s.sh; echo AFTER", "in-source\nAFTER\n"},
		{"x=$(ls /opt/nope); echo AFTER", "AFTER\n"},
		{"f(){ ls /opt/nope || echo caught; }; f; echo AFTER", "caught\nAFTER\n"},
		{"ls /opt/nope | cat; echo AFTER", "AFTER\n"},
	}
	for _, tc := range cases {
		env := &shellEnv{HostShell: "/bin/bash", Cleaned: []string{"PATH=/usr/bin", "TEMP=/tmp"}}
		file, err := parseScript(tc.script, "bash")
		if err != nil {
			t.Fatal(err)
		}
		var stdout, stderr bytes.Buffer
		result := runMvdan(
			action{kind: actionMvdan, script: tc.script, recordCmd: tc.script, file: file},
			runOptions{
				dir:    dir,
				stdin:  strings.NewReader(""),
				stdout: &stdout,
				stderr: &stderr,
				env:    env,
				goos:   "windows",
			},
		)
		if result.exit != 0 || stdout.String() != tc.want {
			t.Fatalf("%q: exit=%d stdout=%q stderr=%q", tc.script, result.exit, stdout.String(), stderr.String())
		}
	}
}

func TestReviewWindowsBuiltinsWithUnmappedPOSIXArguments(t *testing.T) {
	dir := t.TempDir()
	env := &shellEnv{HostShell: "/bin/bash", Cleaned: []string{"PATH=/usr/bin", "TEMP=/tmp"}}
	run := func(script string) (int, string, string) {
		t.Helper()
		file, err := parseScript(script, "bash")
		if err != nil {
			t.Fatal(err)
		}
		var stdout, stderr bytes.Buffer
		result := runMvdan(
			action{kind: actionMvdan, script: script, recordCmd: script, file: file},
			runOptions{
				dir:    dir,
				stdin:  strings.NewReader(""),
				stdout: &stdout,
				stderr: &stderr,
				env:    env,
				goos:   "windows",
			},
		)
		return result.exit, stdout.String(), stderr.String()
	}

	// test and [ are stateless, so they run in a child host bash.
	exit, stdout, stderr := run(`D=/etc; [ -d "$D" ] && echo yes`)
	if exit != 0 || stdout != "yes\n" || stderr != "" {
		t.Fatalf("test builtin: exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}

	// cd, source and . change shell state; an unmapped path must fail instead of
	// succeeding in a child shell where the state would be lost.
	exit, stdout, stderr = run(`D=/etc; cd "$D" && echo "in $PWD"`)
	if exit == 0 || stdout != "" || stderr == "" {
		t.Fatalf("cd /etc: exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}
	exit, stdout, stderr = run(`D=/etc; cd "$D" && touch deleted-here`)
	if exit == 0 || stdout != "" || stderr == "" {
		t.Fatalf("cd /etc touch: exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}
	if _, err := os.Stat(filepath.Join(dir, "deleted-here")); err == nil {
		t.Fatalf("cd /etc created a file in the old directory")
	}

	lib := "/var/tmp/xade-review-lib.sh"
	if err := os.WriteFile(lib, []byte("V=set\n"), 0o644); err != nil {
		t.Fatal(err)
	}
	defer os.Remove(lib)
	script := `F=` + lib + `; . "$F" && echo "V=$V"`
	exit, stdout, stderr = run(script)
	if exit == 0 || stdout != "" || stderr == "" {
		t.Fatalf("source unmapped path: exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}
}

func TestReviewMiddlewareErrorConversionDoesNotNeedASlot(t *testing.T) {
	converted, code := convertMiddlewareError(&rawExitError{code: 256})
	if code == nil || *code != 256 {
		t.Fatalf("raw exit code = %v, want 256", code)
	}
	if exit, ok := exitCodeFromErr(converted); !ok || exit == 0 {
		t.Fatalf("raw exit converted to %v, %v; want non-zero status", exit, ok)
	}
	broken := fmt.Errorf("write |1: %w", syscall.EPIPE)
	converted, code = convertMiddlewareError(broken)
	if code == nil || *code != 141 {
		t.Fatalf("broken pipe code = %v, want 141", code)
	}
	if exit, ok := exitCodeFromErr(converted); !ok || exit != 141 {
		t.Fatalf("broken pipe converted to %v, %v", exit, ok)
	}
}
