package main

import (
	"errors"
	"runtime"
	"strings"

	"mvdan.cc/sh/v3/expand"
	"mvdan.cc/sh/v3/syntax"
)

type envelope struct {
	userCmd       string
	evalStdinNull bool
}

type actionKind int

const (
	actionMvdan actionKind = iota
	actionMvdanEnvelope
	actionHost
)

type action struct {
	kind      actionKind
	script    string
	recordCmd string
	file      *syntax.File
	envelope  *envelope
	userFile  *syntax.File
	userSrc   string
}

func parseScript(source, name string) (*syntax.File, error) {
	return syntax.NewParser().Parse(strings.NewReader(source), name)
}

func staticWordParts(parts []syntax.WordPart) bool {
	for _, part := range parts {
		switch p := part.(type) {
		case *syntax.Lit:
		case *syntax.SglQuoted:
		case *syntax.DblQuoted:
			if !staticWordParts(p.Parts) {
				return false
			}
		default:
			return false
		}
	}
	return true
}

func staticWordValue(word *syntax.Word) (string, bool) {
	if word == nil || !staticWordParts(word.Parts) {
		return "", false
	}
	value, err := expand.Literal(nil, word)
	if err != nil {
		return "", false
	}
	return value, true
}

func literalWordValue(word *syntax.Word) (string, bool) {
	if word == nil || len(word.Parts) == 0 {
		return "", false
	}
	if lit, ok := word.Parts[0].(*syntax.Lit); ok && len(word.Parts) == 1 {
		return lit.Value, true
	}
	if quoted, ok := word.Parts[0].(*syntax.SglQuoted); ok && len(word.Parts) == 1 && !quoted.Dollar {
		return quoted.Value, true
	}
	if quoted, ok := word.Parts[0].(*syntax.DblQuoted); ok && len(word.Parts) == 1 && !quoted.Dollar &&
		len(quoted.Parts) == 1 {
		if lit, ok := quoted.Parts[0].(*syntax.Lit); ok {
			return lit.Value, true
		}
	}
	return "", false
}

func flattenAndOperands(stmt *syntax.Stmt) []*syntax.Stmt {
	if stmt == nil {
		return nil
	}
	if !stmt.Background && !stmt.Negated && !stmt.Coprocess && !stmt.Disown && len(stmt.Redirs) == 0 {
		if bc, ok := stmt.Cmd.(*syntax.BinaryCmd); ok && bc.Op == syntax.AndStmt {
			left := flattenAndOperands(bc.X)
			right := flattenAndOperands(bc.Y)
			return append(left, right...)
		}
	}
	return []*syntax.Stmt{stmt}
}

func isClobberFile(redirect *syntax.Redirect) bool {
	if redirect == nil || redirect.Op != syntax.RdrClob {
		return false
	}
	if redirect.N != nil && redirect.N.Value != "1" {
		return false
	}
	if redirect.Word == nil {
		return false
	}
	_, ok := literalWordValue(redirect.Word)
	return ok
}

func isPwdCall(call *syntax.CallExpr) (hasP, hasW, ok bool) {
	if call == nil || len(call.Args) == 0 || call.Args[0].Lit() != "pwd" {
		return false, false, false
	}
	for _, arg := range call.Args[1:] {
		value := arg.Lit()
		if value == "" || !strings.HasPrefix(value, "-") || len(value) < 2 {
			return false, false, false
		}
		for _, flag := range value[1:] {
			switch flag {
			case 'P':
				hasP = true
			case 'W':
				hasW = true
			default:
				return false, false, false
			}
		}
	}
	return hasP, hasW, true
}

func containsPwdTail(stmt *syntax.Stmt, source string) bool {
	if stmt == nil || stmt.Background || stmt.Negated {
		return false
	}
	if call, ok := stmt.Cmd.(*syntax.CallExpr); ok {
		hasP, _, ok := isPwdCall(call)
		if !ok || !hasP || len(stmt.Redirs) != 1 || !isClobberFile(stmt.Redirs[0]) {
			return false
		}
		return true
	}
	block, ok := stmt.Cmd.(*syntax.Block)
	if !ok || len(block.Stmts) == 0 {
		return false
	}
	last := block.Stmts[len(block.Stmts)-1]
	operands := flattenAndOperands(last)
	if len(operands) == 0 {
		return false
	}
	pwdStmt := operands[len(operands)-1]
	call, ok := pwdStmt.Cmd.(*syntax.CallExpr)
	if !ok {
		return false
	}
	hasP, hasW, ok := isPwdCall(call)
	if !ok || !hasP || !hasW {
		return false
	}
	hasClobber := false
	for _, redirect := range stmt.Redirs {
		if isClobberFile(redirect) {
			hasClobber = true
		}
	}
	for _, redirect := range pwdStmt.Redirs {
		if isClobberFile(redirect) {
			hasClobber = true
		}
	}
	if !hasClobber {
		// The clobber redirect may be attached anywhere inside the block's
		// final statement chain (for example on an inner brace group).
		syntax.Walk(last, func(node syntax.Node) bool {
			if redirect, ok := node.(*syntax.Redirect); ok && isClobberFile(redirect) {
				hasClobber = true
			}
			return true
		})
	}
	_ = source
	return hasClobber
}

func extractEvalStmt(stmt *syntax.Stmt) (string, bool, bool) {
	if stmt == nil || stmt.Background || stmt.Negated || stmt.Coprocess || stmt.Disown {
		return "", false, false
	}
	call, ok := stmt.Cmd.(*syntax.CallExpr)
	if !ok || len(call.Args) != 2 || call.Args[0].Lit() != "eval" {
		return "", false, false
	}
	userCmd, ok := staticWordValue(call.Args[1])
	if !ok {
		return "", false, false
	}
	stdinNull := false
	for _, redirect := range stmt.Redirs {
		if redirect.Op != syntax.RdrIn || (redirect.N != nil && redirect.N.Value != "0") {
			return "", false, false
		}
		value, ok := literalWordValue(redirect.Word)
		if !ok || value != "/dev/null" || stdinNull {
			return "", false, false
		}
		stdinNull = true
	}
	return userCmd, stdinNull, true
}

func extractEnvelope(source string, file *syntax.File) (*envelope, bool) {
	if file == nil || len(file.Stmts) == 0 {
		return nil, false
	}
	last := file.Stmts[len(file.Stmts)-1]
	if last.Background || last.Negated {
		return nil, false
	}
	if _, ok := last.Cmd.(*syntax.BinaryCmd); !ok {
		return nil, false
	}
	operands := flattenAndOperands(last)
	if len(operands) < 2 {
		return nil, false
	}
	tail := operands[len(operands)-1]
	eval := operands[len(operands)-2]
	if !containsPwdTail(tail, source) {
		return nil, false
	}
	userCmd, stdinNull, ok := extractEvalStmt(eval)
	if !ok {
		return nil, false
	}
	return &envelope{userCmd: userCmd, evalStdinNull: stdinNull}, true
}

func hasProcSubst(node syntax.Node) bool {
	found := false
	if node == nil {
		return false
	}
	syntax.Walk(node, func(n syntax.Node) bool {
		if _, ok := n.(*syntax.ProcSubst); ok {
			found = true
		}
		return !found
	})
	return found
}

func flatWords(words []*syntax.Word) bool {
	for _, word := range words {
		if hasProcSubst(word) {
			return false
		}
	}
	return true
}

func flatRedirects(redirects []*syntax.Redirect) bool {
	for _, redirect := range redirects {
		if hasProcSubst(redirect) {
			return false
		}
	}
	return true
}

func flatCall(call *syntax.CallExpr) bool {
	if call == nil {
		return false
	}
	for _, assign := range call.Assigns {
		if hasProcSubst(assign) {
			return false
		}
	}
	if len(call.Args) == 0 {
		// Assignment-only statements are plain flat commands.
		return true
	}
	name := call.Args[0].Lit()
	if name == "eval" || name == "trap" {
		return false
	}
	return flatWords(call.Args)
}

func flatDecl(decl *syntax.DeclClause) bool {
	if decl == nil {
		return false
	}
	for _, assign := range decl.Args {
		if hasProcSubst(assign) {
			return false
		}
	}
	for _, assign := range decl.Assigns {
		if hasProcSubst(assign) {
			return false
		}
	}
	return true
}

func flatStmt(stmt *syntax.Stmt) bool {
	if stmt == nil || stmt.Background || stmt.Negated || stmt.Coprocess || stmt.Disown {
		return false
	}
	if !flatRedirects(stmt.Redirs) {
		return false
	}
	return flatCommand(stmt.Cmd)
}

func flatPipeStmt(stmt *syntax.Stmt) bool {
	if stmt == nil || stmt.Background || stmt.Negated || stmt.Coprocess || stmt.Disown {
		return false
	}
	if !flatRedirects(stmt.Redirs) {
		return false
	}
	if bc, ok := stmt.Cmd.(*syntax.BinaryCmd); ok {
		switch bc.Op {
		case syntax.Pipe, syntax.PipeAll:
			return flatPipeStmt(bc.X) && flatPipeStmt(bc.Y)
		default:
			return false
		}
	}
	return flatCommand(stmt.Cmd)
}

func flatCommand(cmd syntax.Command) bool {
	switch c := cmd.(type) {
	case *syntax.CallExpr:
		return flatCall(c)
	case *syntax.DeclClause:
		return flatDecl(c)
	case *syntax.BinaryCmd:
		switch c.Op {
		case syntax.Pipe, syntax.PipeAll:
			return flatPipeStmt(c.X) && flatPipeStmt(c.Y)
		case syntax.AndStmt, syntax.OrStmt:
			return flatStmt(c.X) && flatStmt(c.Y)
		default:
			return false
		}
	default:
		return false
	}
}

func isFlatFile(file *syntax.File) bool {
	if file == nil || len(file.Stmts) == 0 {
		return true
	}
	for _, stmt := range file.Stmts {
		if !flatStmt(stmt) {
			return false
		}
	}
	return true
}

// rewriteClobberText replaces >| with > (keeping the exact byte length by
// turning | into a space) only at the byte offsets of parsed RdrClob nodes, so
// quoted text and heredoc bodies are never touched.
func rewriteClobberText(src string) string {
	file, err := parseScript(src, "bash")
	if err != nil {
		return src
	}
	var offsets []uint
	syntax.Walk(file, func(node syntax.Node) bool {
		if redirect, ok := node.(*syntax.Redirect); ok && redirect.Op == syntax.RdrClob {
			offsets = append(offsets, redirect.OpPos.Offset())
		}
		return true
	})
	if len(offsets) == 0 {
		return src
	}
	out := []byte(src)
	for _, offset := range offsets {
		start := int(offset)
		if start+1 < len(out) && out[start] == '>' && out[start+1] == '|' {
			out[start+1] = ' '
		}
	}
	return string(out)
}

func rewriteClobbers(file *syntax.File) {
	if file == nil {
		return
	}
	syntax.Walk(file, func(node syntax.Node) bool {
		if redirect, ok := node.(*syntax.Redirect); ok && redirect.Op == syntax.RdrClob {
			redirect.Op = syntax.RdrOut
		}
		return true
	})
}

func makeSentinelCall(sentinel, arg string, pos syntax.Pos) *syntax.CallExpr {
	command := &syntax.Word{Parts: []syntax.WordPart{
		&syntax.Lit{ValuePos: pos, ValueEnd: pos, Value: sentinel},
	}}
	argument := &syntax.Word{Parts: []syntax.WordPart{
		&syntax.SglQuoted{Left: pos, Right: pos, Value: arg},
	}}
	return &syntax.CallExpr{Args: []*syntax.Word{command, argument}}
}

// transformAST rewrites >| redirects and turns export/declare clauses into
// sentinel calls that route through our execution middleware so they can be
// recorded alongside ordinary commands.
func transformAST(file *syntax.File, source, sentinelDecl string) {
	if file == nil {
		return
	}
	syntax.Walk(file, func(node syntax.Node) bool {
		switch n := node.(type) {
		case *syntax.Stmt:
			if decl, ok := n.Cmd.(*syntax.DeclClause); ok && decl != nil {
				start, end := decl.Pos().Offset(), decl.End().Offset()
				if end > start && int(end) <= len(source) {
					n.Cmd = makeSentinelCall(sentinelDecl, source[start:end], decl.Pos())
				}
			}
		case *syntax.Redirect:
			if n.Op == syntax.RdrClob {
				n.Op = syntax.RdrOut
			}
		}
		return true
	})
}

func redirectEndForSpan(redirect *syntax.Redirect) uint {
	if redirect.Hdoc != nil {
		if redirect.Word != nil {
			return redirect.Word.End().Offset()
		}
		return redirect.OpPos.Offset() + 2
	}
	return redirect.End().Offset()
}

func stmtSpanEnd(stmt *syntax.Stmt, includeHeredoc bool) uint {
	var end uint
	if stmt.Cmd != nil {
		end = stmt.Cmd.End().Offset()
	}
	for _, redirect := range stmt.Redirs {
		var rEnd uint
		if includeHeredoc {
			rEnd = redirect.End().Offset()
		} else {
			rEnd = redirectEndForSpan(redirect)
		}
		if rEnd > end {
			end = rEnd
		}
	}
	return end
}

func collectStmtSpans(file *syntax.File) map[*syntax.Stmt]uint {
	spans := make(map[*syntax.Stmt]uint)
	if file == nil {
		return spans
	}
	syntax.Walk(file, func(node syntax.Node) bool {
		stmt, ok := node.(*syntax.Stmt)
		if !ok || stmt.Cmd == nil {
			return true
		}
		spans[stmt] = stmtSpanEnd(stmt, false)
		return true
	})
	return spans
}

func stmtSourceRange(source string, start, end uint) string {
	if start >= end || int(start) >= len(source) {
		return ""
	}
	if int(end) > len(source) {
		end = uint(len(source))
	}
	return strings.TrimSpace(source[start:end])
}

func stmtSource(s string, stmt *syntax.Stmt, spans map[*syntax.Stmt]uint) string {
	if stmt == nil {
		return ""
	}
	start := stmt.Pos().Offset()
	end, ok := spans[stmt]
	if !ok {
		end = stmt.End().Offset()
	}
	return stmtSourceRange(s, start, end)
}

func stmtSourceFull(s string, stmt *syntax.Stmt) string {
	if stmt == nil {
		return ""
	}
	return stmtSourceRange(s, stmt.Pos().Offset(), stmtSpanEnd(stmt, true))
}

// transformBackground replaces background statements with detached re-exec
// sentinel commands so the parent returns immediately and the child survives.
func transformBackground(file *syntax.File, source string, spans map[*syntax.Stmt]uint, sentinelDetach string) {
	if file == nil {
		return
	}
	syntax.Walk(file, func(node syntax.Node) bool {
		stmt, ok := node.(*syntax.Stmt)
		if !ok || !stmt.Background {
			return true
		}
		command := stmtSourceFull(source, stmt)
		if command == "" {
			stmt.Background = false
			return true
		}
		stmt.Cmd = makeSentinelCall(sentinelDetach, command, stmt.Pos())
		stmt.Background = false
		stmt.Negated = false
		stmt.Coprocess = false
		stmt.Disown = false
		stmt.Redirs = nil
		stmt.Semicolon = syntax.Pos{}
		return true
	})
}

func parseUserCommand(userCmd string) (*syntax.File, error) {
	rewritten := rewriteClobberText(userCmd)
	return parseScript(rewritten, "bash")
}

func usesUnsupportedBashFeature(file *syntax.File) bool {
	if file == nil {
		return false
	}
	found := false
	syntax.Walk(file, func(node syntax.Node) bool {
		if found {
			return false
		}
		switch n := node.(type) {
		case *syntax.ParamExp:
			if n.Param != nil && (n.Param.Value == "PIPESTATUS" || n.Param.Value == "BASH_VERSION") {
				found = true
				return false
			}
		case *syntax.CallExpr:
			if len(n.Args) == 0 {
				return true
			}
			name, ok := literalWordValue(n.Args[0])
			if !ok {
				name = n.Args[0].Lit()
			}
			argsStart := 1
			if (name == "builtin" || name == "command") && len(n.Args) > 1 {
				target, ok := literalWordValue(n.Args[1])
				if !ok {
					target = n.Args[1].Lit()
				}
				name = target
				argsStart = 2
			}
			if name == "ulimit" {
				found = true
				return false
			}
			if name == "printf" {
				for _, arg := range n.Args[argsStart:] {
					value, ok := literalWordValue(arg)
					if !ok {
						value = arg.Lit()
					}
					if strings.HasPrefix(value, "-v") && len(value) >= 2 {
						found = true
						return false
					}
				}
			}
		}
		return true
	})
	return found
}

func validShellName(name string) bool {
	if name == "" || !isASCIILetter(name[0]) && name[0] != '_' {
		return false
	}
	for i := 1; i < len(name); i++ {
		b := name[i]
		if !isASCIILetter(b) && (b < '0' || b > '9') && b != '_' {
			return false
		}
	}
	return true
}

func tokenHasUnmappedPOSIXPath(goos, field string, ctx pathContext) bool {
	if goos != "windows" {
		return false
	}
	candidate := field
	if strings.HasPrefix(candidate, "--") {
		if eq := strings.IndexByte(candidate, '='); eq >= 0 {
			candidate = candidate[eq+1:]
		}
	} else if eq := strings.IndexByte(candidate, '='); eq > 0 && validShellName(candidate[:eq]) {
		candidate = candidate[eq+1:]
	}
	if !strings.HasPrefix(candidate, "/") || strings.HasPrefix(candidate, "//") {
		return false
	}
	for _, part := range splitPathListForOS("windows", candidate) {
		if strings.HasPrefix(part, "/") && !strings.HasPrefix(part, "//") &&
			ctx.mapPath(part) == part {
			return true
		}
	}
	return false
}

func wordHasUnmappedPOSIXPath(goos string, word *syntax.Word, ctx pathContext) bool {
	if goos != "windows" || word == nil {
		return false
	}
	value, ok := staticWordValue(word)
	if !ok {
		return false
	}
	for _, field := range strings.Fields(value) {
		if tokenHasUnmappedPOSIXPath(goos, field, ctx) {
			return true
		}
	}
	return false
}

func isPathBuiltin(name string) bool {
	switch name {
	case "cd", "source", ".", "test", "[":
		return true
	}
	return false
}

func usesUnmappedPOSIXPathInBuiltinForOS(goos string, file *syntax.File, ctx pathContext) bool {
	if goos != "windows" || file == nil {
		return false
	}
	found := false
	syntax.Walk(file, func(node syntax.Node) bool {
		if found {
			return false
		}
		call, ok := node.(*syntax.CallExpr)
		if !ok || len(call.Args) == 0 {
			return true
		}
		name, ok := literalWordValue(call.Args[0])
		if !ok {
			name = call.Args[0].Lit()
		}
		if !isPathBuiltin(name) {
			return true
		}
		for _, arg := range call.Args[1:] {
			if wordHasUnmappedPOSIXPath(goos, arg, ctx) {
				found = true
				return false
			}
		}
		return true
	})
	return found
}

func usesUnmappedPOSIXPathForOS(goos string, file *syntax.File, ctx pathContext) bool {
	if goos != "windows" || file == nil {
		return false
	}
	found := false
	syntax.Walk(file, func(node syntax.Node) bool {
		if found {
			return false
		}
		// Only redirects go through Windows path mapping outside command
		// arguments; argument paths are checked per command at exec time so
		// patterns like grep '/api/' do not force the whole script to host.
		if redirect, ok := node.(*syntax.Redirect); ok {
			if wordHasUnmappedPOSIXPath(goos, redirect.Word, ctx) {
				found = true
				return false
			}
		}
		return true
	})
	return found
}

func envHasNoPathConv(goos string, entries []string) bool {
	value, ok := envLookupFor(goos, entries, "MSYS_NO_PATHCONV")
	return ok && value != "" && value != "0"
}

func classifyInvocationForOS(goos string, args []string, envInfo *shellEnv) (action, error) {
	hostAvailable := envInfo.HostShell != ""
	hostAction := func(recordCmd string) action {
		return action{kind: actionHost, recordCmd: recordCmd}
	}
	hostRecordCmd := func() string {
		if len(args) >= 2 && args[0] == "-c" {
			return args[1]
		}
		for i, arg := range args {
			if strings.HasPrefix(arg, "-") && !strings.HasPrefix(arg, "--") &&
				len(arg) > 1 && strings.ContainsRune(arg[1:], 'c') {
				if i+1 < len(args) {
					return args[i+1]
				}
			}
		}
		return strings.Join(args, " ")
	}
	if len(args) != 2 || args[0] != "-c" {
		if hostAvailable {
			return hostAction(hostRecordCmd()), nil
		}
		return action{}, errors.New("unsupported shell invocation")
	}
	script := args[1]
	file, err := parseScript(script, "bash")
	if err != nil {
		if hostAvailable {
			return hostAction(script), nil
		}
		return action{}, err
	}
	envUnsupported := envInfo.HasBashEnv || envInfo.HasExportedFunction
	noPathConv := envHasNoPathConv(goos, envInfo.Cleaned)
	ctx := envInfo.pathContext(goos)
	if env, ok := extractEnvelope(script, file); ok {
		userFile, userErr := parseUserCommand(env.userCmd)
		userFlat := userErr == nil && isFlatFile(userFile)
		userUnsupported := envUnsupported ||
			(userErr == nil && usesUnsupportedBashFeature(userFile))
		userUnmapped := !noPathConv && goos == "windows" && userErr == nil &&
			(usesUnmappedPOSIXPathForOS(goos, userFile, ctx) ||
				usesUnmappedPOSIXPathInBuiltinForOS(goos, userFile, ctx))
		snapshotsUnsupported := !scriptSnapshotsSupported(envInfo, ctx, file, userFile)
		if hostAvailable && (userUnsupported || userUnmapped || snapshotsUnsupported) {
			return hostAction(env.userCmd), nil
		}
		if userFlat || !hostAvailable {
			return action{
				kind:      actionMvdanEnvelope,
				script:    script,
				recordCmd: env.userCmd,
				file:      file,
				envelope:  env,
				userFile:  userFile,
				userSrc:   rewriteClobberText(env.userCmd),
			}, nil
		}
		return hostAction(env.userCmd), nil
	}
	scriptUnsupported := envUnsupported || usesUnsupportedBashFeature(file)
	scriptUnmapped := !noPathConv && goos == "windows" &&
		(usesUnmappedPOSIXPathForOS(goos, file, ctx) ||
			usesUnmappedPOSIXPathInBuiltinForOS(goos, file, ctx))
	snapshotsUnsupported := !scriptSnapshotsSupported(envInfo, ctx, file)
	if scriptUnsupported || scriptUnmapped || snapshotsUnsupported {
		if hostAvailable {
			return hostAction(script), nil
		}
	}
	if isFlatFile(file) {
		return action{kind: actionMvdan, script: script, recordCmd: script, file: file}, nil
	}
	if hostAvailable {
		return hostAction(script), nil
	}
	return action{kind: actionMvdan, script: script, recordCmd: script, file: file}, nil
}

func classifyInvocation(args []string, envInfo *shellEnv) (action, error) {
	return classifyInvocationForOS(runtime.GOOS, args, envInfo)
}
