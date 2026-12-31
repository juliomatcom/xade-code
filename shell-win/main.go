package main

import (
	"fmt"
	"os"
)

func main() {
	executable, _ := os.Executable()
	env := cleanEnvironment(os.Environ(), executable)
	args := os.Args[1:]
	act, err := classifyInvocation(args, env)
	if err != nil {
		fmt.Fprintln(os.Stderr, err)
		os.Exit(2)
	}
	opts := runOptions{env: env, exePath: executable}
	var result nativeResult
	engine := "mvdan"
	switch act.kind {
	case actionHost:
		engine = "host"
		result = runHost(env.HostShell, args, act.recordCmd, opts)
	default:
		result = runMvdan(act, opts)
	}
	if env.Telemetry != nil {
		run := wireRun{
			V:      2,
			Engine: engine,
			Cmd:    act.recordCmd,
			Cwd:    result.cwd,
			Start:  result.start,
			End:    result.end,
			Exit:   result.exit,
			Pipes:  result.pipes,
		}
		sendTelemetry(env.Telemetry, run)
	}
	os.Exit(result.exit)
}
