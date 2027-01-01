package main

import (
	"bufio"
	"bytes"
	"fmt"
	"os"
	"os/exec"
	"path/filepath"
	"runtime"
	"strings"
	"testing"

	"mvdan.cc/sh/v3/expand"
)

func TestMain(m *testing.M) {
	if os.Getenv("XADE_STUB_HELPER") == "1" {
		os.Exit(runShellStub(os.Args))
	}
	os.Exit(m.Run())
}

func stubMode(name string) string {
	base := strings.ToLower(strings.TrimSuffix(filepath.Base(name), ".exe"))
	switch base {
	case "ugrep", "grep":
		return "grep"
	case "bfs", "find":
		return "find"
	case "rg":
		return "rg"
	}
	return ""
}

// runShellStub acts as Claude's embedded rg/bfs/ugrep stub during tests.
func runShellStub(argv []string) int {
	args := argv[1:]
	for i, arg := range args {
		if arg == "--stub-print-argv0" {
			fmt.Println(argv[0])
			return 0
		}
		if arg == "--stub-print-env" && i+1 < len(args) {
			fmt.Println(os.Getenv(args[i+1]))
			return 0
		}
	}
	mode := stubMode(argv[0])
	if mode == "" {
		mode = stubMode(os.Getenv("ARGV0"))
	}
	if mode == "" {
		joined := " " + strings.Join(args, " ") + " "
		switch {
		case strings.Contains(joined, " -S dfs "):
			mode = "find"
		case strings.Contains(joined, " -G "):
			mode = "grep"
		default:
			mode = "rg"
		}
	}
	if mode == "find" {
		path := ""
		for i := 0; i < len(args); i++ {
			arg := args[i]
			switch arg {
			case "-S", "-regextype":
				i++
			case "-Sdfs":
			default:
				if strings.HasPrefix(arg, "-") {
					continue
				}
				if arg == "dfs" || arg == "findutils-default" {
					continue
				}
				path = arg
			}
		}
		if path != "" {
			if _, err := os.Stat(path); err == nil {
				fmt.Println(path)
				return 0
			}
		}
		fmt.Fprintf(os.Stderr, "find: %s: no such file\n", path)
		return 1
	}
	quiet, count := false, false
	pattern, file := "", ""
	for _, arg := range args {
		switch arg {
		case "-q", "--quiet", "--silent":
			quiet = true
		case "-c", "--count":
			count = true
		case "--":
		default:
			if strings.HasPrefix(arg, "-") {
				continue
			}
			if pattern == "" {
				pattern = arg
			} else {
				file = arg
			}
		}
	}
	if file == "" {
		fmt.Fprintln(os.Stderr, "stub: missing file")
		return 2
	}
	data, err := os.ReadFile(file)
	if err != nil {
		fmt.Fprintf(os.Stderr, "stub: %v\n", err)
		return 2
	}
	matched := 0
	var out bytes.Buffer
	scanner := bufio.NewScanner(bytes.NewReader(data))
	for scanner.Scan() {
		line := scanner.Text()
		if !strings.Contains(line, pattern) {
			continue
		}
		matched++
		if !quiet && !count {
			out.WriteString(line)
			out.WriteByte('\n')
		}
	}
	if count {
		fmt.Fprintf(&out, "%d\n", matched)
	}
	if out.Len() > 0 {
		_, _ = os.Stdout.Write(out.Bytes())
	}
	if matched > 0 {
		return 0
	}
	return 1
}

func snapshotFixtureTemplate(t *testing.T) string {
	t.Helper()
	path := filepath.Join("..", "crates", "shell-bin", "tests", "fixtures", "claude_snapshot.sh")
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatalf("read fixture: %v", err)
	}
	return string(data)
}

func testHostBash() string {
	candidates := []string{"/bin/bash", "/usr/bin/bash"}
	if runtime.GOOS == "windows" {
		candidates = []string{
			`C:\Program Files\Git\bin\bash.exe`,
			`C:\Program Files\Git\usr\bin\bash.exe`,
			`C:\Program Files (x86)\Git\bin\bash.exe`,
			`C:\Program Files (x86)\Git\usr\bin\bash.exe`,
		}
		if path, err := exec.LookPath("bash.exe"); err == nil {
			candidates = append(candidates, path)
		}
	} else if path, err := exec.LookPath("bash"); err == nil {
		candidates = append(candidates, path)
	}
	for _, candidate := range candidates {
		if info, err := os.Stat(candidate); err == nil && !info.IsDir() {
			return candidate
		}
	}
	return ""
}

func snapshotTestEnv(t *testing.T, dir string) *shellEnv {
	t.Helper()
	env := testEnvironment(t, dir, "XADE_STUB_HELPER=1")
	if env.HostShell == "" {
		env.HostShell = testHostBash()
	}
	if env.HostShell == "" {
		t.Skip("no host bash available")
	}
	if runtime.GOOS == "windows" {
		// The snapshot's grep/find/rg pipelines use Git's coreutils.
		root := gitBashRoot(env.HostShell)
		if root != "" {
			pathValue, _ := envLookupFor("windows", env.Cleaned, "PATH")
			entries := splitPathListForOS("windows", pathValue)
			add := []string{
				filepath.ToSlash(filepath.Join(root, "usr", "bin")),
				filepath.ToSlash(filepath.Join(root, "bin")),
			}
			changed := false
			for _, extra := range add {
				present := false
				for _, entry := range entries {
					if samePath(entry, extra) {
						present = true
						break
					}
				}
				if !present {
					entries = append(entries, extra)
					changed = true
				}
			}
			if changed {
				env.Cleaned = envSetFor("windows", env.Cleaned, "PATH", strings.Join(entries, ";"))
			}
		}
	}
	return env
}

func snapshotEnvelopeScript(snapshot, userCmd, cwdFile string) string {
	return "source " + shellQuote(filepath.ToSlash(snapshot)) +
		" && eval " + quoteSingle(userCmd) +
		" < /dev/null && pwd -P >| " + shellQuote(filepath.ToSlash(cwdFile))
}

func msysTestPath(path string) string {
	path = filepath.ToSlash(path)
	if runtime.GOOS == "windows" && len(path) >= 2 && isASCIILetter(path[0]) && path[1] == ':' {
		return "/" + strings.ToLower(path[:1]) + path[2:]
	}
	return path
}

func runSnapshotCase(t *testing.T, dir string, env *shellEnv, script string) (int, string, string) {
	t.Helper()
	act, err := classifyInvocation([]string{"-c", script}, env)
	if err != nil {
		t.Fatalf("classify: %v", err)
	}
	if act.kind != actionMvdanEnvelope && act.kind != actionMvdan {
		t.Fatalf("snapshot classified as host (%v)", act.kind)
	}
	var stdout, stderr bytes.Buffer
	result := runMvdan(act, runOptions{
		dir:     dir,
		stdin:   strings.NewReader(""),
		stdout:  &stdout,
		stderr:  &stderr,
		env:     env,
		goos:    runtime.GOOS,
		exePath: filepath.Join(dir, "xade-shell.exe"),
	})
	return result.exit, stdout.String(), stderr.String()
}

func TestClaudeSnapshotGrepFindRgFunctions(t *testing.T) {
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "data.txt"), []byte("root here\nother line\nroot again\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	snapshot := filepath.Join(dir, "snapshot.sh")
	content := strings.ReplaceAll(snapshotFixtureTemplate(t), "@STUB@", shellQuote(filepath.ToSlash(exe)))
	if err := os.WriteFile(snapshot, []byte(content), 0o600); err != nil {
		t.Fatal(err)
	}
	env := snapshotTestEnv(t, dir)
	cwdFile := filepath.Join(dir, "claude-cwd")

	cases := []struct {
		cmd  string
		want string
	}{
		{"grep root data.txt", "root here\nroot again\n"},
		{"find data.txt", "data.txt\n"},
		{"rg root data.txt", "root here\nroot again\n"},
		{"grep -q root data.txt || echo WRONG", ""},
		{"grep -q root data.txt && echo found", "found\n"},
		{"grep -q missing data.txt || echo not-found", "not-found\n"},
		{"n=$(grep -c root data.txt); echo n=$n", "n=2\n"},
		{"grep root data.txt | tail -1", "root again\n"},
		{"grep -c root data.txt | tail -1", "2\n"},
		{"grep root data.txt && echo yes", "root here\nroot again\nyes\n"},
		{"grep missing data.txt || echo none", "none\n"},
		{"find data.txt | tail -1", "data.txt\n"},
		{"rg -c root data.txt", "2\n"},
	}
	for _, tc := range cases {
		script := snapshotEnvelopeScript(snapshot, tc.cmd, cwdFile)
		exit, stdout, stderr := runSnapshotCase(t, dir, env, script)
		if exit != 0 || stdout != tc.want || stderr != "" {
			t.Fatalf("%q: exit=%d stdout=%q stderr=%q", tc.cmd, exit, stdout, stderr)
		}
		if runtime.GOOS == "windows" {
			continue
		}
		var hostOut, hostErr bytes.Buffer
		host := runHost(env.HostShell, []string{"-c", script}, tc.cmd, runOptions{
			dir:    dir,
			stdin:  strings.NewReader(""),
			stdout: &hostOut,
			stderr: &hostErr,
			env:    env,
		})
		if host.exit != exit || hostOut.String() != stdout {
			t.Fatalf("%q: host bash exit=%d stdout=%q stderr=%q", tc.cmd, host.exit, hostOut.String(), hostErr.String())
		}
	}
}

func TestSnapshotExecOptions(t *testing.T) {
	dir := t.TempDir()
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	env := snapshotTestEnv(t, dir)
	script := "(exec -a expected-argv0 " + shellQuote(filepath.ToSlash(exe)) + " --stub-print-argv0)"
	file, err := parseScript(script, "bash")
	if err != nil {
		t.Fatal(err)
	}
	var stdout, stderr bytes.Buffer
	result := runMvdan(action{
		kind:      actionMvdan,
		script:    script,
		recordCmd: script,
		file:      file,
	}, runOptions{
		dir:     dir,
		stdin:   strings.NewReader(""),
		stdout:  &stdout,
		stderr:  &stderr,
		env:     env,
		exePath: filepath.Join(dir, "xade-shell.exe"),
	})
	if result.exit != 0 || stdout.String() != "expected-argv0\n" || stderr.Len() != 0 {
		t.Fatalf("exec -a: exit=%d stdout=%q stderr=%q", result.exit, stdout.String(), stderr.String())
	}
}

func TestUnsupportedSnapshotFallsBackToHost(t *testing.T) {
	dir := t.TempDir()
	snapshot := filepath.Join(dir, "unsupported.sh")
	if err := os.WriteFile(snapshot, []byte("ulimit -n >/dev/null\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	env := snapshotTestEnv(t, dir)
	cwdFile := filepath.Join(dir, "claude-cwd")
	userCmd := "echo ran"
	script := "source " + shellQuote(msysTestPath(snapshot)) +
		" && eval " + quoteSingle(userCmd) +
		" < /dev/null && pwd -P >| " + shellQuote(msysTestPath(cwdFile))
	act, err := classifyInvocation([]string{"-c", script}, env)
	if err != nil {
		t.Fatal(err)
	}
	if act.kind != actionHost {
		t.Fatalf("kind = %v, want host", act.kind)
	}
	if act.recordCmd != userCmd {
		t.Fatalf("recordCmd = %q, want %q", act.recordCmd, userCmd)
	}
	var stdout, stderr bytes.Buffer
	result := runHost(env.HostShell, []string{"-c", script}, act.recordCmd, runOptions{
		dir:    dir,
		stdin:  strings.NewReader(""),
		stdout: &stdout,
		stderr: &stderr,
		env:    env,
	})
	if result.exit != 0 || stdout.String() != "ran\n" {
		t.Fatalf("host fallback exit=%d stdout=%q stderr=%q", result.exit, stdout.String(), stderr.String())
	}
}

func TestDynamicSourceRunsNativelyAndRecordsPipes(t *testing.T) {
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "x"), []byte(":\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	env := snapshotTestEnv(t, dir)
	script := `source "$HOME/x" && false | tail -1`
	act, err := classifyInvocation([]string{"-c", script}, env)
	if err != nil {
		t.Fatal(err)
	}
	if act.kind != actionMvdan {
		t.Fatalf("kind = %v, want mvdan", act.kind)
	}
	var stdout, stderr bytes.Buffer
	result := runMvdan(act, runOptions{
		dir:     dir,
		stdin:   strings.NewReader(""),
		stdout:  &stdout,
		stderr:  &stderr,
		env:     env,
		exePath: filepath.Join(dir, "xade-shell.exe"),
	})
	if result.exit != 0 || stdout.Len() != 0 || stderr.Len() != 0 {
		t.Fatalf("exit=%d stdout=%q stderr=%q", result.exit, stdout.String(), stderr.String())
	}
	found := false
	for _, pipe := range result.pipes {
		if len(pipe.Stages) == 2 &&
			pipe.Stages[0].Cmd == "false" &&
			pipe.Stages[0].Exit != nil && *pipe.Stages[0].Exit == 1 &&
			pipe.Stages[1].Cmd == "tail -1" &&
			pipe.Stages[1].Exit != nil && *pipe.Stages[1].Exit == 0 {
			found = true
		}
	}
	if !found {
		t.Fatalf("missing false | tail -1 pipe stages [1, 0]: %#v", result.pipes)
	}
}

func TestUnusedSnapshotFunctionStillRunsNatively(t *testing.T) {
	dir := t.TempDir()
	lib := filepath.Join(dir, "lib.sh")
	if err := os.WriteFile(lib, []byte("bad() { ulimit -n >/dev/null; }\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	env := snapshotTestEnv(t, dir)
	script := "source " + shellQuote(filepath.ToSlash(lib)) + " && echo ok"
	act, err := classifyInvocation([]string{"-c", script}, env)
	if err != nil {
		t.Fatal(err)
	}
	if act.kind != actionMvdan {
		t.Fatalf("unused function classified as %v, want mvdan", act.kind)
	}
	var stdout, stderr bytes.Buffer
	result := runMvdan(act, runOptions{
		dir:     dir,
		stdin:   strings.NewReader(""),
		stdout:  &stdout,
		stderr:  &stderr,
		env:     env,
		exePath: filepath.Join(dir, "xade-shell.exe"),
	})
	if result.exit != 0 || stdout.String() != "ok\n" || stderr.Len() != 0 {
		t.Fatalf("exit=%d stdout=%q stderr=%q", result.exit, stdout.String(), stderr.String())
	}
	reachable := "source " + shellQuote(filepath.ToSlash(lib)) + " && bad 2>/dev/null"
	act, err = classifyInvocation([]string{"-c", reachable}, env)
	if err != nil {
		t.Fatal(err)
	}
	if act.kind != actionHost {
		t.Fatalf("reachable unsupported function classified as %v, want host", act.kind)
	}
}

func TestSetDashDashAndUserOptionErrors(t *testing.T) {
	dir := t.TempDir()
	exit, stdout, stderr, _ := executeForTest(t, dir, `set -- -o foo; printf '%s|%s|%s\n' "$#" "$1" "$2"`)
	if exit != 0 || stdout != "2|-o|foo\n" || stderr != "" {
		t.Fatalf("set --: exit=%d stdout=%q stderr=%q", exit, stdout, stderr)
	}
	for _, script := range []string{"set -o noclobber", "shopt -s failglob", "shopt -s bogus"} {
		exit, _, stderr, _ := executeForTest(t, dir, script)
		if exit == 0 || stderr == "" {
			t.Fatalf("%q: exit=%d stderr=%q, want non-zero error", script, exit, stderr)
		}
	}
}

func TestSourcePreservesArgsReturnAndDeclarePlusX(t *testing.T) {
	dir := t.TempDir()
	lib := filepath.Join(dir, "lib.sh")
	if err := os.WriteFile(lib, []byte("f() {\n  local +i x\n  printf 'args=%s,%s\\n' \"$1\" \"$2\"\n}\nf \"$1\" \"$2\"\nreturn 3\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	env := testEnvironment(t, dir)
	script := "source " + shellQuote(filepath.ToSlash(lib)) + " A B\necho rc=$?"
	act, err := classifyInvocation([]string{"-c", script}, env)
	if err != nil {
		t.Fatal(err)
	}
	if act.kind != actionMvdan {
		t.Fatalf("source classified as %v", act.kind)
	}
	var stdout, stderr bytes.Buffer
	result := runMvdan(act, runOptions{
		dir:     dir,
		stdin:   strings.NewReader(""),
		stdout:  &stdout,
		stderr:  &stderr,
		env:     env,
		exePath: filepath.Join(dir, "xade-shell.exe"),
	})
	if result.exit != 0 || stdout.String() != "args=A,B\nrc=3\n" || stderr.Len() != 0 {
		t.Fatalf("source: exit=%d stdout=%q stderr=%q", result.exit, stdout.String(), stderr.String())
	}

	declareLib := filepath.Join(dir, "declare.sh")
	if err := os.WriteFile(declareLib, []byte("declare -x SECRET=value\ndeclare +x SECRET\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	env = testEnvironment(t, dir, "XADE_STUB_HELPER=1")
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	script = "source " + shellQuote(filepath.ToSlash(declareLib)) + "; " +
		shellQuote(filepath.ToSlash(exe)) + " --stub-print-env SECRET"
	act, err = classifyInvocation([]string{"-c", script}, env)
	if err != nil {
		t.Fatal(err)
	}
	if act.kind != actionMvdan {
		t.Fatalf("declare source classified as %v", act.kind)
	}
	stdout.Reset()
	stderr.Reset()
	result = runMvdan(act, runOptions{
		dir:     dir,
		stdin:   strings.NewReader(""),
		stdout:  &stdout,
		stderr:  &stderr,
		env:     env,
		exePath: filepath.Join(dir, "xade-shell.exe"),
	})
	if result.exit != 0 || stdout.String() != "\n" || stderr.Len() != 0 {
		t.Fatalf("declare +x: exit=%d stdout=%q stderr=%q", result.exit, stdout.String(), stderr.String())
	}
}

func TestExecNonExecutableReturns126(t *testing.T) {
	dir := t.TempDir()
	var target string
	if runtime.GOOS == "windows" {
		// On Windows, there are no Unix execute bits and Git Bash executes text files as scripts;
		// a directory is reliably non-executable and must exit 126.
		target = filepath.Join(dir, "noexec-dir")
		if err := os.MkdirAll(target, 0o755); err != nil {
			t.Fatal(err)
		}
	} else {
		target = filepath.Join(dir, "noexec.sh")
		if err := os.WriteFile(target, []byte("#!/bin/sh\nexit 0\n"), 0o600); err != nil {
			t.Fatal(err)
		}
	}
	env := snapshotTestEnv(t, dir)
	for _, script := range []string{
		"exec -a foo " + shellQuote(filepath.ToSlash(target)),
		"exec " + shellQuote(filepath.ToSlash(target)),
	} {
		act, err := classifyInvocation([]string{"-c", script}, env)
		if err != nil {
			t.Fatal(err)
		}
		var stdout, stderr bytes.Buffer
		result := runMvdan(act, runOptions{
			dir:     dir,
			stdin:   strings.NewReader(""),
			stdout:  &stdout,
			stderr:  &stderr,
			env:     env,
			exePath: filepath.Join(dir, "xade-shell.exe"),
		})
		if result.exit != 126 {
			t.Fatalf("%q: non-executable exec exit=%d stdout=%q stderr=%q, want 126", script, result.exit, stdout.String(), stderr.String())
		}
	}
}

func TestRewriteSourceTextOnlyPlusIAndR(t *testing.T) {
	plusX := "declare +x SECRET\n"
	if rewritten, changed := rewriteSourceText(plusX); changed || rewritten != plusX {
		t.Fatalf("rewriteSourceText changed +x: %q, %v", rewritten, changed)
	}
	plusI := "f() { local +i x; }\n"
	rewritten, changed := rewriteSourceText(plusI)
	if !changed || strings.Contains(rewritten, "+i") {
		t.Fatalf("rewriteSourceText did not strip +i: %q, %v", rewritten, changed)
	}
	plusR := "local +r x\n"
	rewritten, changed = rewriteSourceText(plusR)
	if !changed || strings.Contains(rewritten, "+r") {
		t.Fatalf("rewriteSourceText did not strip +r: %q, %v", rewritten, changed)
	}
}

func TestDeclarePlusXSyntaxShapes(t *testing.T) {
	dir := t.TempDir()
	env := testEnvironment(t, dir, "XADE_STUB_HELPER=1")
	exe, err := os.Executable()
	if err != nil {
		t.Fatal(err)
	}
	shapes := []string{
		"declare -x A=one; declare +x A; echo ok\n",
		"declare -x A=one; declare +x A && echo ok\n",
		"if true; then declare -x A=one; declare +x A; fi\necho ok\n",
	}
	for i, content := range shapes {
		lib := filepath.Join(dir, fmt.Sprintf("shape%d.sh", i))
		if err := os.WriteFile(lib, []byte(content), 0o600); err != nil {
			t.Fatal(err)
		}
		script := "source " + shellQuote(filepath.ToSlash(lib)) + "; " +
			shellQuote(filepath.ToSlash(exe)) + " --stub-print-env A"
		act, err := classifyInvocation([]string{"-c", script}, env)
		if err != nil {
			t.Fatal(err)
		}
		if act.kind != actionMvdan {
			t.Fatalf("shape %d classified as %v", i, act.kind)
		}
		var stdout, stderr bytes.Buffer
		result := runMvdan(act, runOptions{
			dir:     dir,
			stdin:   strings.NewReader(""),
			stdout:  &stdout,
			stderr:  &stderr,
			env:     env,
			exePath: filepath.Join(dir, "xade-shell.exe"),
		})
		lines := strings.Split(strings.TrimSuffix(stdout.String(), "\n"), "\n")
		if result.exit != 0 || stderr.Len() != 0 || len(lines) != 2 || lines[0] != "ok" || lines[1] != "" {
			t.Fatalf("shape %d %q: exit=%d stdout=%q stderr=%q", i, content, result.exit, stdout.String(), stderr.String())
		}
	}
}

func TestMapfileAndReadarrayStayNative(t *testing.T) {
	dir := t.TempDir()
	if err := os.WriteFile(filepath.Join(dir, "data.txt"), []byte("a\nb\n"), 0o600); err != nil {
		t.Fatal(err)
	}
	lib := filepath.Join(dir, "arrays.sh")
	content := "mapfile -t A < data.txt\necho ${#A[@]}\nreadarray -t B < data.txt\necho ${#B[@]}\n"
	if err := os.WriteFile(lib, []byte(content), 0o600); err != nil {
		t.Fatal(err)
	}
	env := snapshotTestEnv(t, dir)
	script := "source " + shellQuote(filepath.ToSlash(lib))
	act, err := classifyInvocation([]string{"-c", script}, env)
	if err != nil {
		t.Fatal(err)
	}
	if act.kind != actionMvdan {
		t.Fatalf("mapfile/readarray classified as %v, want mvdan", act.kind)
	}
	var stdout, stderr bytes.Buffer
	result := runMvdan(act, runOptions{
		dir:     dir,
		stdin:   strings.NewReader(""),
		stdout:  &stdout,
		stderr:  &stderr,
		env:     env,
		exePath: filepath.Join(dir, "xade-shell.exe"),
	})
	if result.exit != 0 || stdout.String() != "2\n2\n" || stderr.Len() != 0 {
		t.Fatalf("mapfile/readarray: exit=%d stdout=%q stderr=%q", result.exit, stdout.String(), stderr.String())
	}
}

func TestOSTYPEUnexportedOnWindows(t *testing.T) {
	base := expand.ListEnviron("PATH=/usr/bin", "OSTYPE=linux-gnu")
	win := withDefaultShellOSType(base, "windows")
	vr := win.Get("OSTYPE")
	if !vr.IsSet() || vr.Exported || vr.Str != "msys" {
		t.Fatalf("windows OSTYPE = %#v", vr)
	}
	if vr.Local {
		t.Fatalf("windows OSTYPE should not be local: %#v", vr)
	}
	win.Each(func(name string, vr expand.Variable) bool {
		if name == "OSTYPE" {
			t.Fatalf("windows OSTYPE must not be iterated/exported: %#v", vr)
		}
		return true
	})
	linux := withDefaultShellOSType(expand.ListEnviron("PATH=/usr/bin"), "linux")
	if got := linux.Get("OSTYPE"); !got.IsSet() || got.Exported || got.Str != "linux-gnu" {
		t.Fatalf("linux OSTYPE = %#v", got)
	}
}

func TestRunMvdanWindowsOSTYPE(t *testing.T) {
	dir := t.TempDir()
	env := snapshotTestEnv(t, dir)
	script := "echo $OSTYPE"
	file, err := parseScript(script, "bash")
	if err != nil {
		t.Fatal(err)
	}
	var stdout, stderr bytes.Buffer
	result := runMvdan(action{
		kind:      actionMvdan,
		script:    script,
		recordCmd: script,
		file:      file,
	}, runOptions{
		dir:     dir,
		stdin:   strings.NewReader(""),
		stdout:  &stdout,
		stderr:  &stderr,
		env:     env,
		goos:    "windows",
		exePath: filepath.Join(dir, "xade-shell.exe"),
	})
	if result.exit != 0 || stdout.String() != "msys\n" || stderr.Len() != 0 {
		t.Fatalf("windows OSTYPE: exit=%d stdout=%q stderr=%q", result.exit, stdout.String(), stderr.String())
	}
}
