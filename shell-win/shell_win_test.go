package main

import (
	"bytes"
	"encoding/json"
	"net"
	"os"
	"path/filepath"
	"strings"
	"testing"
	"time"
)

func testEnvironment(t *testing.T, dir string, extra ...string) *shellEnv {
	t.Helper()
	base := []string{
		"PATH=" + os.Getenv("PATH"),
		"HOME=" + dir,
		"TMPDIR=" + dir,
	}
	base = append(base, extra...)
	exe := filepath.Join(dir, "xade-shell.exe")
	return cleanEnvironment(base, exe)
}

func executeForTest(t *testing.T, dir, script string, extraEnv ...string) (int, string, string, nativeResult) {
	t.Helper()
	env := testEnvironment(t, dir, extraEnv...)
	act, err := classifyInvocation([]string{"-c", script}, env)
	if err != nil {
		t.Fatalf("classify %q: %v", script, err)
	}
	var stdout, stderr bytes.Buffer
	opts := runOptions{
		dir:     dir,
		stdin:   strings.NewReader(""),
		stdout:  &stdout,
		stderr:  &stderr,
		env:     env,
		exePath: filepath.Join(dir, "xade-shell.exe"),
	}
	var result nativeResult
	if act.kind == actionHost {
		result = runHost(env.HostShell, []string{"-c", script}, act.recordCmd, opts)
	} else {
		result = runMvdan(act, opts)
	}
	return result.exit, stdout.String(), stderr.String(), result
}

func TestOutputExitAndCwd(t *testing.T) {
	dir := t.TempDir()
	script := "printf 'a\\nb\\n' | tr a-z A-Z; exit 7"
	exit, stdout, stderr, result := executeForTest(t, dir, script)
	if exit != 7 {
		t.Fatalf("exit = %d, stderr=%q", exit, stderr)
	}
	if stdout != "A\nB\n" {
		t.Fatalf("stdout = %q", stdout)
	}
	if !samePath(result.cwd, dir) {
		t.Fatalf("cwd = %q, want %q", result.cwd, dir)
	}
	if len(result.pipes) != 2 {
		t.Fatalf("pipes = %#v", result.pipes)
	}
	first := result.pipes[0]
	if len(first.Stages) != 2 {
		t.Fatalf("stages = %#v", first.Stages)
	}
	if first.Stages[0].Exit == nil || *first.Stages[0].Exit != 0 {
		t.Fatalf("stage0 exit = %v", first.Stages[0].Exit)
	}
	if first.Stages[0].Cmd != "printf 'a\\nb\\n'" {
		t.Fatalf("stage0 cmd = %q", first.Stages[0].Cmd)
	}
	if first.Stages[1].Cmd != "tr a-z A-Z" {
		t.Fatalf("stage1 cmd = %q", first.Stages[1].Cmd)
	}
	if first.Stages[1].Exit == nil || *first.Stages[1].Exit != 0 {
		t.Fatalf("stage1 exit = %v", first.Stages[1].Exit)
	}
	if len(result.pipes[1].Stages) != 1 || result.pipes[1].Stages[0].Cmd != "exit 7" {
		t.Fatalf("pipes[1] = %#v", result.pipes[1])
	}
	if result.pipes[1].Stages[0].Exit == nil || *result.pipes[1].Stages[0].Exit != 7 {
		t.Fatalf("exit stage = %v", result.pipes[1].Stages[0].Exit)
	}
}

func TestYesHeadFastAndSigpipe(t *testing.T) {
	dir := t.TempDir()
	start := time.Now()
	exit, stdout, stderr, result := executeForTest(t, dir, "yes | head -1")
	elapsed := time.Since(start)
	if exit != 0 || stdout != "y\n" {
		t.Fatalf("exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}
	if elapsed > 2*time.Second {
		t.Fatalf("yes | head -1 took %v", elapsed)
	}
	if len(result.pipes) != 1 || len(result.pipes[0].Stages) != 2 {
		t.Fatalf("pipes = %#v", result.pipes)
	}
	stage := result.pipes[0].Stages[0]
	if stage.Exit == nil || *stage.Exit != 141 {
		t.Fatalf("yes exit = %v, want 141", stage.Exit)
	}
	if !stage.Cut {
		t.Fatalf("yes stage should be cut")
	}
}

func TestBinaryPipePassesBytesThrough(t *testing.T) {
	dir := t.TempDir()
	data := make([]byte, 4096)
	for i := range data {
		data[i] = byte(i)
	}
	if err := os.WriteFile(filepath.Join(dir, "binary.bin"), data, 0o600); err != nil {
		t.Fatal(err)
	}
	env := testEnvironment(t, dir)
	act, err := classifyInvocation([]string{"-c", "cat binary.bin | cat"}, env)
	if err != nil {
		t.Fatal(err)
	}
	var stdout, stderr bytes.Buffer
	result := runMvdan(act, runOptions{
		dir: dir, stdin: strings.NewReader(""), stdout: &stdout, stderr: &stderr, env: env,
	})
	if result.exit != 0 {
		t.Fatalf("exit=%d stderr=%q", result.exit, stderr.String())
	}
	if !bytes.Equal(stdout.Bytes(), data) {
		t.Fatalf("binary output differs")
	}
	if len(result.pipes) != 1 || len(result.pipes[0].Stages) != 2 {
		t.Fatalf("pipes = %#v", result.pipes)
	}
	first := result.pipes[0].Stages[0]
	if first.Out == nil || *first.Out != string(data) {
		t.Fatalf("first stage output missing or wrong: %v", first.Out)
	}
	if first.Cut {
		t.Fatalf("first stage unexpected cut")
	}
}

func TestHiddenFailureBeforeTailRecordsExitAndOutput(t *testing.T) {
	dir := t.TempDir()
	script := "sh -c 'i=0; while [ $i -lt 12 ]; do echo FAILED-$i; i=$((i+1)); done; exit 101' | tail -5"
	exit, stdout, stderr, result := executeForTest(t, dir, script)
	if exit != 0 || stderr != "" {
		t.Fatalf("exit=%d stderr=%q", exit, stderr)
	}
	want := "FAILED-7\nFAILED-8\nFAILED-9\nFAILED-10\nFAILED-11\n"
	if stdout != want {
		t.Fatalf("stdout=%q want=%q", stdout, want)
	}
	if len(result.pipes) != 1 || len(result.pipes[0].Stages) != 2 {
		t.Fatalf("pipes=%#v", result.pipes)
	}
	stages := result.pipes[0].Stages
	if stages[0].Exit == nil || *stages[0].Exit != 101 {
		t.Fatalf("stage0 exit=%v", stages[0].Exit)
	}
	if stages[1].Exit == nil || *stages[1].Exit != 0 {
		t.Fatalf("stage1 exit=%v", stages[1].Exit)
	}
	if stages[0].Out == nil || !strings.Contains(*stages[0].Out, "FAILED-0\n") ||
		!strings.Contains(*stages[0].Out, "FAILED-6\n") {
		t.Fatalf("stage0 out=%v", stages[0].Out)
	}
	if stages[1].Out != nil {
		t.Fatalf("final stage should not capture output: %v", *stages[1].Out)
	}
}

func TestEnvelopeExtractionAndExecutionWithClobber(t *testing.T) {
	cases := []string{
		"source /tmp/snap.sh && eval 'echo hi' < /dev/null && pwd -P >| /tmp/cwd",
		"source /tmp/snap.sh 2>/dev/null || true && { \\builtin unalias -- x; } >/dev/null 2>&1 || true && eval 'echo hi' && pwd -P >| /tmp/cwd",
		"source /tmp/snap.sh && eval 'echo hi' && { case ${PWD-} in /c/*) : ;; esac && pwd -PW; } >| /tmp/cwd",
	}
	for _, script := range cases {
		file, err := parseScript(script, "bash")
		if err != nil {
			t.Fatalf("parse %q: %v", script, err)
		}
		env, ok := extractEnvelope(script, file)
		if !ok {
			t.Fatalf("envelope not matched: %q", script)
		}
		if env.userCmd != "echo hi" {
			t.Fatalf("user cmd = %q", env.userCmd)
		}
	}
	for _, bad := range []string{
		`source x && eval "$CMDX" && pwd -P >| /tmp/cwd`,
		`source x && eval 'echo hi' > /tmp/out && pwd -P >| /tmp/cwd`,
		`source x && eval 'echo hi' 2>/dev/null && pwd -P >| /tmp/cwd`,
		`source x && eval 'echo hi' && pwd -P >| /tmp/cwd > /tmp/other`,
	} {
		file, err := parseScript(bad, "bash")
		if err != nil {
			continue
		}
		if _, ok := extractEnvelope(bad, file); ok {
			t.Fatalf("unexpected envelope match: %q", bad)
		}
	}

	dir := t.TempDir()
	snapshot := filepath.Join(dir, "snapshot.sh")
	if err := os.WriteFile(snapshot, []byte("export SNAP=hello_from_snapshot\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	cwdFile := filepath.Join(dir, "claude-cwd")
	if err := os.WriteFile(cwdFile, []byte("old"), 0o600); err != nil {
		t.Fatal(err)
	}
	userCmd := `echo "$SNAP" | tr a-z A-Z`
	script := "source " + snapshot + " && eval " + quoteSingle(userCmd) + " < /dev/null && pwd -P >| " + cwdFile
	exit, stdout, stderr, result := executeForTest(t, dir, script)
	if exit != 0 || stderr != "" {
		t.Fatalf("exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}
	if stdout != "HELLO_FROM_SNAPSHOT\n" {
		t.Fatalf("stdout=%q", stdout)
	}
	cwdBytes, err := os.ReadFile(cwdFile)
	if err != nil {
		t.Fatal(err)
	}
	if !samePath(strings.TrimSpace(string(cwdBytes)), dir) {
		t.Fatalf("cwd file = %q", string(cwdBytes))
	}
	if len(result.pipes) != 1 || len(result.pipes[0].Stages) != 2 {
		t.Fatalf("pipes=%#v", result.pipes)
	}
	if result.pipes[0].Stages[0].Cmd != `echo "$SNAP"` ||
		result.pipes[0].Stages[1].Cmd != "tr a-z A-Z" {
		t.Fatalf("stage cmds = %q, %q", result.pipes[0].Stages[0].Cmd, result.pipes[0].Stages[1].Cmd)
	}
	for _, pipe := range result.pipes {
		for _, stage := range pipe.Stages {
			if strings.Contains(stage.Cmd, "snapshot") || strings.Contains(stage.Cmd, "pwd -P") ||
				stage.Cmd == "eval" {
				t.Fatalf("recorded opaque stage: %q", stage.Cmd)
			}
		}
	}

	outFile := filepath.Join(dir, "clobber.txt")
	if err := os.WriteFile(outFile, []byte("old"), 0o600); err != nil {
		t.Fatal(err)
	}
	userClobber := "echo new >| clobber.txt"
	script = "source " + snapshot + " && eval " + quoteSingle(userClobber) + " && pwd -P >| " + cwdFile
	exit, stdout, stderr, result = executeForTest(t, dir, script)
	if exit != 0 || stderr != "" {
		t.Fatalf("clobber envelope exit=%d stderr=%q stdout=%q", exit, stderr, stdout)
	}
	content, err := os.ReadFile(outFile)
	if err != nil {
		t.Fatal(err)
	}
	if strings.TrimSpace(string(content)) != "new" {
		t.Fatalf("clobber file = %q", content)
	}
	if len(result.pipes) == 0 || result.pipes[0].Stages[0].Cmd != userClobber {
		t.Fatalf("clobber stages = %#v", result.pipes)
	}

	// A user command containing single quotes still decodes and runs.
	userQuoted := "echo 'single quoted'"
	script = "source " + snapshot + " && eval " + quoteSingle(userQuoted) + " && pwd -P >| " + cwdFile
	exit, stdout, stderr, _ = executeForTest(t, dir, script)
	if exit != 0 || stdout != "single quoted\n" || stderr != "" {
		t.Fatalf("single-quote envelope exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}

	// Block tail shape with pwd -PW.
	blockCwd := filepath.Join(dir, "block-cwd")
	script = "source " + snapshot + " && eval " + quoteSingle(userCmd) + " < /dev/null && { case ${PWD-} in /c/*) : ;; esac && pwd -PW; } >| " + blockCwd
	exit, stdout, stderr, _ = executeForTest(t, dir, script)
	if exit != 0 || stdout != "HELLO_FROM_SNAPSHOT\n" || stderr != "" {
		t.Fatalf("block envelope exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}
	content, err = os.ReadFile(blockCwd)
	if err != nil {
		t.Fatal(err)
	}
	if !samePath(strings.TrimSpace(string(content)), dir) {
		t.Fatalf("block cwd file = %q", content)
	}
}

func quoteSingle(text string) string {
	return "'" + strings.ReplaceAll(text, "'", "'\\''") + "'"
}

func TestPwdWindowsFlags(t *testing.T) {
	dir := t.TempDir()
	exit, stdout, stderr, _ := executeForTest(t, dir, "pwd -W; pwd -PW")
	if exit != 0 || stderr != "" {
		t.Fatalf("exit=%d stderr=%q", exit, stderr)
	}
	lines := strings.Split(strings.TrimSpace(stdout), "\n")
	if len(lines) != 2 {
		t.Fatalf("output=%q", stdout)
	}
	for _, line := range lines {
		if !samePath(line, dir) {
			t.Fatalf("pwd output = %q, want %q", line, dir)
		}
	}
	if got := windowsDrivePath(`C:\Users\me\repo`); got != "C:/Users/me/repo" {
		t.Fatalf("windowsDrivePath drive = %q", got)
	}
	if got := windowsDrivePath("/c/Users/me/repo"); got != "C:/Users/me/repo" {
		t.Fatalf("windowsDrivePath msys = %q", got)
	}
}

func TestMSYSPathMapping(t *testing.T) {
	cases := map[string]string{
		"/c/Users/me":      "C:/Users/me",
		"/d":               "D:/",
		"/e/project/src":   "E:/project/src",
		"/cygdrive/c/work": "C:/work",
		"/tmp/local":       "/tmp/local",
		"relative/path":    "relative/path",
	}
	for input, want := range cases {
		if got := mapMSYSPath(input); got != want {
			t.Fatalf("mapMSYSPath(%q) = %q, want %q", input, got, want)
		}
	}
	args := mapPathArgs([]string{"cat", "/c/Users/me/file.txt", "--flag"})
	if args[1] != "C:/Users/me/file.txt" || args[2] != "--flag" {
		t.Fatalf("mapPathArgs = %#v", args)
	}
}

func TestSetEStopsAfterFailure(t *testing.T) {
	dir := t.TempDir()
	exit, stdout, stderr, result := executeForTest(t, dir, "set -e; false; echo should-not-print")
	if exit != 1 || stdout != "" || stderr != "" {
		t.Fatalf("exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}
	for _, pipe := range result.pipes {
		for _, stage := range pipe.Stages {
			if strings.Contains(stage.Cmd, "should-not-print") {
				t.Fatalf("unexecuted command recorded: %q", stage.Cmd)
			}
		}
	}
}

func TestEnvironmentCleanupAndBusyboxOrdering(t *testing.T) {
	root := t.TempDir()
	shellDir := filepath.Join(root, "shell")
	busybox := filepath.Join(shellDir, "busybox")
	if err := os.MkdirAll(busybox, 0o755); err != nil {
		t.Fatal(err)
	}
	if err := os.MkdirAll(filepath.Join(root, "other"), 0o755); err != nil {
		t.Fatal(err)
	}
	bash := filepath.Join(shellDir, "bash.exe")
	if err := os.WriteFile(bash, []byte("#!/bin/sh\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	userBash := filepath.Join(root, "user-bash")
	system32 := filepath.Join(root, "Windows", "System32")
	other := filepath.Join(root, "other")
	path := strings.Join([]string{shellDir, other, system32}, string(os.PathListSeparator))
	env := cleanEnvironment([]string{
		"PATH=" + path,
		"SHELL=" + bash,
		"CLAUDE_CODE_SHELL=" + bash,
		"XADE_SHELL_DIR=" + shellDir,
		"XADE_SHELL_PORT=4517",
		"XADE_SHELL_TOKEN=secret",
		"XADE_SHELL_SESSION=session-1",
		"XADE_SHELL_OVERRIDE=CLAUDE_CODE_SHELL",
		"XADE_SHELL_ORIG_OVERRIDE=" + userBash,
		"XADE_SHELL_ORIG_SHELL=" + userBash,
	}, filepath.Join(root, "xade-shell.exe"))
	if env.Telemetry == nil || env.Telemetry.Port != 4517 || env.Telemetry.Token != "secret" {
		t.Fatalf("telemetry = %#v", env.Telemetry)
	}
	for _, entry := range env.Cleaned {
		if strings.HasPrefix(strings.ToUpper(entry), "XADE_SHELL_") {
			t.Fatalf("leaked env: %q", entry)
		}
	}
	if got, _ := envLookup(env.Cleaned, "SHELL"); got != userBash {
		t.Fatalf("SHELL = %q, want %q", got, userBash)
	}
	if got, _ := envLookup(env.Cleaned, "CLAUDE_CODE_SHELL"); got != userBash {
		t.Fatalf("CLAUDE_CODE_SHELL = %q, want %q", got, userBash)
	}
	cleanPath, _ := envLookup(env.Cleaned, "PATH")
	parts := splitPathList(cleanPath)
	busyIndex, systemIndex, otherIndex := -1, -1, -1
	for i, part := range parts {
		if samePath(part, busybox) {
			busyIndex = i
		}
		if samePath(part, system32) {
			systemIndex = i
		}
		if samePath(part, other) {
			otherIndex = i
		}
		if samePath(part, shellDir) {
			t.Fatalf("shell dir remained in PATH: %q", cleanPath)
		}
	}
	if busyIndex < 0 || systemIndex < 0 || busyIndex >= systemIndex {
		t.Fatalf("busybox index %d should precede System32 index %d: %q", busyIndex, systemIndex, cleanPath)
	}
	if otherIndex < 0 {
		t.Fatalf("only XADE_SHELL_DIR should be removed from PATH: %q", cleanPath)
	}

	sentinelEnv := cleanEnvironment([]string{
		"PATH=/usr/bin",
		"SHELL=" + bash,
		"XADE_SHELL_DIR=" + shellDir,
		"XADE_SHELL_ORIG_SHELL=" + shellUnsetValue,
	}, filepath.Join(root, "xade-shell.exe"))
	if _, ok := envLookup(sentinelEnv.Cleaned, "SHELL"); ok {
		t.Fatalf("SHELL should be unset with sentinel original")
	}
	plain := cleanEnvironment([]string{"PATH=/usr/bin", "SHELL=/bin/zsh", "XADE_SHELL_DIR=" + shellDir}, filepath.Join(root, "xade-shell.exe"))
	if got, _ := envLookup(plain.Cleaned, "SHELL"); got != "/bin/zsh" {
		t.Fatalf("SHELL outside shell dir changed: %q", got)
	}
	missing := cleanEnvironment([]string{"PATH=/usr/bin", "XADE_SHELL_DIR=" + shellDir}, filepath.Join(root, "xade-shell.exe"))
	if missing.Telemetry != nil {
		t.Fatalf("missing token/port should disable telemetry: %#v", missing.Telemetry)
	}
}

func startTelemetryServer(t *testing.T, mode string) (int, chan wireMessage, func()) {
	t.Helper()
	listener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	messages := make(chan wireMessage, 1)
	done := make(chan struct{})
	go func() {
		defer close(done)
		for {
			conn, err := listener.Accept()
			if err != nil {
				return
			}
			go func(conn net.Conn) {
				defer conn.Close()
				_ = conn.SetReadDeadline(time.Now().Add(2 * time.Second))
				var buf bytes.Buffer
				chunk := make([]byte, 4096)
				for !strings.Contains(buf.String(), "\n") {
					n, err := conn.Read(chunk)
					if n > 0 {
						buf.Write(chunk[:n])
					}
					if err != nil {
						return
					}
				}
				line := strings.TrimSpace(buf.String())
				var message wireMessage
				if json.Unmarshal([]byte(line), &message) == nil {
					select {
					case messages <- message:
					default:
					}
				}
				switch mode {
				case "ok":
					_, _ = conn.Write([]byte("{\"ok\":true}\n"))
				case "reject":
					_, _ = conn.Write([]byte("{\"ok\":false}\n"))
				case "slow":
					time.Sleep(2 * time.Second)
					_, _ = conn.Write([]byte("{\"ok\":true}\n"))
				}
			}(conn)
		}
	}()
	return listener.Addr().(*net.TCPAddr).Port, messages, func() {
		_ = listener.Close()
		<-done
	}
}

func TestTelemetryWireJSONAndServerModes(t *testing.T) {
	port, messages, stop := startTelemetryServer(t, "ok")
	defer stop()
	exitVal := 7
	out := "A\n"
	run := wireRun{
		V: 2, Engine: "mvdan", Cmd: "echo hi", Cwd: "/w", Start: 100, End: 200,
		Exit: exitVal, Pipes: []wirePipe{{
			Cwd: "/w",
			Stages: []wireStage{{
				Cmd: "echo hi", Exit: &exitVal, Out: &out, Cut: false,
			}},
		}},
	}
	sendTelemetry(&telemetryConfig{Port: port, Token: "secret", Session: "session-1"}, run)
	select {
	case message := <-messages:
		if message.Auth != "secret" || message.SessionID != "session-1" {
			t.Fatalf("message = %#v", message)
		}
		if message.Run.V != 2 || message.Run.Engine != "mvdan" || message.Run.Cmd != "echo hi" ||
			message.Run.Cwd != "/w" || message.Run.Exit != 7 || len(message.Run.Pipes) != 1 {
			t.Fatalf("run = %#v", message.Run)
		}
		stage := message.Run.Pipes[0].Stages[0]
		if stage.Cmd != "echo hi" || stage.Exit == nil || *stage.Exit != 7 ||
			stage.Out == nil || *stage.Out != "A\n" {
			t.Fatalf("stage = %#v", stage)
		}
	case <-time.After(2 * time.Second):
		t.Fatal("no telemetry received")
	}

	// Wire JSON keeps the exact field names Rust expects, including nulls.
	raw, err := json.Marshal(run)
	if err != nil {
		t.Fatal(err)
	}
	var obj map[string]any
	if err := json.Unmarshal(raw, &obj); err != nil {
		t.Fatal(err)
	}
	for _, key := range []string{"v", "engine", "cmd", "cwd", "start", "end", "exit", "pipes"} {
		if _, ok := obj[key]; !ok {
			t.Fatalf("missing run field %q in %s", key, raw)
		}
	}

	port, _, stop = startTelemetryServer(t, "reject")
	defer stop()
	start := time.Now()
	sendTelemetry(&telemetryConfig{Port: port, Token: "secret", Session: "s"}, run)
	if elapsed := time.Since(start); elapsed > 500*time.Millisecond {
		t.Fatalf("reject took %v", elapsed)
	}

	port, _, stop = startTelemetryServer(t, "slow")
	defer stop()
	start = time.Now()
	sendTelemetry(&telemetryConfig{Port: port, Token: "secret", Session: "s"}, run)
	if elapsed := time.Since(start); elapsed > 600*time.Millisecond {
		t.Fatalf("slow took %v", elapsed)
	}

	closedListener, err := net.Listen("tcp", "127.0.0.1:0")
	if err != nil {
		t.Fatal(err)
	}
	closedPort := closedListener.Addr().(*net.TCPAddr).Port
	_ = closedListener.Close()
	start = time.Now()
	sendTelemetry(&telemetryConfig{Port: closedPort, Token: "secret", Session: "s"}, run)
	if elapsed := time.Since(start); elapsed > 500*time.Millisecond {
		t.Fatalf("missing took %v", elapsed)
	}
}

func TestEnvCleanupInsideNativeShell(t *testing.T) {
	dir := t.TempDir()
	root, err := os.MkdirTemp("", "xade-env-")
	if err != nil {
		t.Fatal(err)
	}
	defer os.RemoveAll(root)
	shellDir := filepath.Join(root, "shell")
	if err := os.MkdirAll(shellDir, 0o755); err != nil {
		t.Fatal(err)
	}
	bash := filepath.Join(shellDir, "bash.exe")
	if err := os.WriteFile(bash, []byte("#!/bin/sh\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	userClaude := filepath.Join(root, "user-bash")
	script := `printf '%s\n%s\n' "$SHELL" "$CLAUDE_CODE_SHELL"; env | grep '^XADE_SHELL_' || true`
	exit, stdout, stderr, _ := executeForTest(t, dir, script,
		"SHELL="+bash,
		"CLAUDE_CODE_SHELL="+bash,
		"XADE_SHELL_DIR="+shellDir,
		"XADE_SHELL_OVERRIDE=CLAUDE_CODE_SHELL",
		"XADE_SHELL_ORIG_OVERRIDE="+userClaude,
		"XADE_SHELL_ORIG_SHELL="+userClaude,
		"XADE_SHELL_PORT=4517",
		"XADE_SHELL_TOKEN=secret",
		"XADE_SHELL_SESSION=session",
	)
	if exit != 0 || stderr != "" {
		t.Fatalf("exit=%d stderr=%q", exit, stderr)
	}
	lines := strings.Split(strings.TrimSpace(stdout), "\n")
	if len(lines) != 2 || lines[0] != userClaude || lines[1] != userClaude {
		t.Fatalf("stdout=%q", stdout)
	}
	if strings.Contains(stdout, "XADE_SHELL_") {
		t.Fatalf("leaked XADE env: %q", stdout)
	}
}

func TestHostFallbackUsesGitBashWhenAvailable(t *testing.T) {
	dir := t.TempDir()
	bin := filepath.Join(dir, "git", "bin")
	if err := os.MkdirAll(bin, 0o755); err != nil {
		t.Fatal(err)
	}
	realBash := "/bin/bash"
	if _, err := os.Stat(realBash); err != nil {
		t.Skip("no /bin/bash")
	}
	hostBash := filepath.Join(bin, "bash.exe")
	if err := os.Symlink(realBash, hostBash); err != nil {
		t.Fatal(err)
	}
	env := testEnvironment(t, dir, "XADE_SHELL_ORIG_SHELL="+hostBash)
	script := "if true; then echo host-fallback; fi"
	act, err := classifyInvocation([]string{"-c", script}, env)
	if err != nil {
		t.Fatal(err)
	}
	if act.kind != actionHost {
		t.Fatalf("kind = %v, want host (host shell %q)", act.kind, env.HostShell)
	}
	if env.HostShell != hostBash {
		t.Fatalf("host shell = %q, want %q", env.HostShell, hostBash)
	}
	var stdout, stderr bytes.Buffer
	result := runHost(env.HostShell, []string{"-c", script}, act.recordCmd, runOptions{
		dir: dir, stdin: strings.NewReader(""), stdout: &stdout, stderr: &stderr, env: env,
	})
	if result.exit != 0 || stdout.String() != "host-fallback\n" || stderr.Len() != 0 {
		t.Fatalf("exit=%d stdout=%q stderr=%q", result.exit, stdout.String(), stderr.String())
	}
	if len(result.pipes) != 0 {
		t.Fatalf("host pipes = %#v", result.pipes)
	}
}

func TestNonFlatFallbackRunsInMvdanAndRecordsSimpleCommands(t *testing.T) {
	dir := t.TempDir()
	exit, stdout, stderr, result := executeForTest(t, dir, "if true; then echo hi; fi")
	if exit != 0 || stdout != "hi\n" || stderr != "" {
		t.Fatalf("exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}
	if len(result.pipes) == 0 {
		t.Fatalf("expected recorded simple command in compound fallback")
	}
	found := false
	for _, pipe := range result.pipes {
		for _, stage := range pipe.Stages {
			if stage.Cmd == "echo hi" {
				found = true
			}
		}
	}
	if !found {
		t.Fatalf("echo hi not recorded: %#v", result.pipes)
	}
}

func TestEvalFallbackRewritesClobber(t *testing.T) {
	dir := t.TempDir()
	exit, stdout, stderr, _ := executeForTest(t, dir, "eval 'echo hi >| evalout'")
	if exit != 0 || stdout != "" || stderr != "" {
		t.Fatalf("exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}
	content, err := os.ReadFile(filepath.Join(dir, "evalout"))
	if err != nil {
		t.Fatal(err)
	}
	if strings.TrimSpace(string(content)) != "hi" {
		t.Fatalf("evalout = %q", content)
	}
}

func TestBackgroundRunsDetachedWithoutHost(t *testing.T) {
	dir := t.TempDir()
	fakeShell := filepath.Join(dir, "xade-shell.exe")
	if err := os.WriteFile(fakeShell, []byte("#!/bin/sh\nexec /bin/sh -c \"$2\"\n"), 0o755); err != nil {
		t.Fatal(err)
	}
	script := "sh -c 'sleep 0.3; echo done > marker' >/dev/null 2>&1 & echo started"
	start := time.Now()
	exit, stdout, stderr, result := executeForTest(t, dir, script)
	elapsed := time.Since(start)
	if exit != 0 || stdout != "started\n" || stderr != "" {
		t.Fatalf("exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}
	if elapsed > 250*time.Millisecond {
		t.Fatalf("background waited %v", elapsed)
	}
	if len(result.pipes) == 0 {
		t.Fatalf("expected foreground stage recorded")
	}
	deadline := time.Now().Add(2 * time.Second)
	for time.Now().Before(deadline) {
		if data, err := os.ReadFile(filepath.Join(dir, "marker")); err == nil {
			if strings.TrimSpace(string(data)) != "done" {
				t.Fatalf("marker = %q", data)
			}
			return
		}
		time.Sleep(20 * time.Millisecond)
	}
	t.Fatal("background child did not write marker")
}

func TestClobberRewriterPreservesLengthAndQuotes(t *testing.T) {
	src := `echo 'a >| b' "c >| d" >| out`
	rewritten := rewriteClobberText(src)
	if len(rewritten) != len(src) {
		t.Fatalf("length changed: %d -> %d", len(src), len(rewritten))
	}
	if !strings.Contains(rewritten, `'a >| b'`) || !strings.Contains(rewritten, `"c >| d"`) {
		t.Fatalf("quoted text changed: %q", rewritten)
	}
	if !strings.HasSuffix(rewritten, ">  out") {
		t.Fatalf("redirect not rewritten: %q", rewritten)
	}
}
