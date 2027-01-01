package main

import (
	"os"
	"path/filepath"
	"strings"

	"mvdan.cc/sh/v3/syntax"
)

var unsupportedSnapshotCommands = map[string]bool{
	"bind":     true,
	"compgen":  true,
	"complete": true,
	"compopt":  true,
	"coproc":   true,
	"disown":   true,
	"enable":   true,
	"fc":       true,
	"history":  true,
	"logout":   true,
	"select":   true,
	"suspend":  true,
	"trap":     true,
	"ulimit":   true,
}

func callNameArgs(args []*syntax.Word) string {
	if len(args) == 0 {
		return ""
	}
	if value, ok := literalWordValue(args[0]); ok {
		return value
	}
	return args[0].Lit()
}

func execOptionsSupported(args []*syntax.Word) bool {
	for _, word := range args {
		value, ok := literalWordValue(word)
		if !ok {
			value = word.Lit()
		}
		if value == "--" {
			return true
		}
		if !strings.HasPrefix(value, "-") || value == "-" {
			return true
		}
		for i := 1; i < len(value); i++ {
			switch value[i] {
			case 'a':
				return true
			case 'c', 'l':
			default:
				return false
			}
		}
	}
	return true
}

func snapshotLookup(goos string, entries []string, name string) (string, bool) {
	if value, ok := envLookupFor(goos, entries, name); ok {
		return value, true
	}
	if name == "HOME" && goos == "windows" {
		if value, ok := envLookupFor(goos, entries, "USERPROFILE"); ok {
			return value, true
		}
	}
	return "", false
}

// expandSourceWord resolves static text, $VAR/${VAR} and ~ using the shell's
// environment. Dynamic expressions return ok=false and are left to the shell.
func expandSourceWord(word *syntax.Word, goos string, entries []string) (string, bool) {
	if word == nil {
		return "", false
	}
	lookup := func(name string) (string, bool) {
		return snapshotLookup(goos, entries, name)
	}
	var out strings.Builder
	for _, part := range word.Parts {
		switch p := part.(type) {
		case *syntax.Lit:
			out.WriteString(p.Value)
		case *syntax.SglQuoted:
			out.WriteString(p.Value)
		case *syntax.DblQuoted:
			for _, inner := range p.Parts {
				switch q := inner.(type) {
				case *syntax.Lit:
					out.WriteString(q.Value)
				case *syntax.ParamExp:
					if q.Exp != nil || q.Index != nil || q.Param == nil {
						return "", false
					}
					value, ok := lookup(q.Param.Value)
					if !ok {
						return "", false
					}
					out.WriteString(value)
				default:
					return "", false
				}
			}
		case *syntax.ParamExp:
			if p.Exp != nil || p.Index != nil || p.Param == nil {
				return "", false
			}
			value, ok := lookup(p.Param.Value)
			if !ok {
				return "", false
			}
			out.WriteString(value)
		default:
			return "", false
		}
	}
	value := out.String()
	if value == "~" || strings.HasPrefix(value, "~/") ||
		(goos == "windows" && strings.HasPrefix(value, `~\`)) {
		home, ok := lookup("HOME")
		if !ok || home == "" {
			return "", false
		}
		value = home + value[1:]
	}
	return value, true
}

type snapshotFlow struct {
	unsupported bool
	calls       map[string]bool
}

func newSnapshotFlow() *snapshotFlow {
	return &snapshotFlow{calls: make(map[string]bool)}
}

type snapshotScan struct {
	goos    string
	entries []string
	ctx     pathContext
	defs    map[string]*snapshotFlow
	roots   map[string]bool
}

func (scan *snapshotScan) analyzeNode(root syntax.Node, info *snapshotFlow, sourcePaths *[]string) {
	if root == nil || info == nil {
		return
	}
	syntax.Walk(root, func(node syntax.Node) bool {
		if info.unsupported || node == nil {
			return false
		}
		switch n := node.(type) {
		case *syntax.FuncDecl:
			// Function bodies are checked only when reachable.
			return false
		case *syntax.Stmt:
			if n.Background || n.Coprocess || n.Disown {
				info.unsupported = true
				return false
			}
		case *syntax.ProcSubst:
			info.unsupported = true
			return false
		case *syntax.CoprocClause:
			info.unsupported = true
			return false
		case *syntax.ForClause:
			if n.Select {
				info.unsupported = true
				return false
			}
		case *syntax.CallExpr:
			if len(n.Args) == 0 {
				return true
			}
			rawName := callNameArgs(n.Args)
			name := rawName
			argsStart := 1
			if (name == "builtin" || name == "command") && len(n.Args) > 1 {
				name = callNameArgs(n.Args[1:])
				argsStart = 2
			}
			if unsupportedSnapshotCommands[name] {
				info.unsupported = true
				return false
			}
			if name == "exec" && !execOptionsSupported(n.Args[argsStart:]) {
				info.unsupported = true
				return false
			}
			if name == "source" || name == "." {
				if sourcePaths != nil && argsStart < len(n.Args) {
					if path, ok := expandSourceWord(n.Args[argsStart], scan.goos, scan.entries); ok {
						*sourcePaths = append(*sourcePaths, path)
					}
				}
				return true
			}
			if rawName != "command" && rawName != "builtin" && rawName != "exec" {
				info.calls[name] = true
			}
		}
		return true
	})
}

func (scan *snapshotScan) collectFuncDefs(file *syntax.File) {
	if file == nil {
		return
	}
	syntax.Walk(file, func(node syntax.Node) bool {
		decl, ok := node.(*syntax.FuncDecl)
		if !ok {
			return true
		}
		info := newSnapshotFlow()
		scan.analyzeNode(decl.Body, info, nil)
		if decl.Name != nil && decl.Name.Value != "" {
			scan.defs[decl.Name.Value] = info
		}
		for _, name := range decl.Names {
			if name != nil && name.Value != "" {
				scan.defs[name.Value] = info
			}
		}
		return false
	})
}

func (scan *snapshotScan) scanScriptFile(file *syntax.File, sourcePaths *[]string) bool {
	if file == nil {
		return true
	}
	scan.collectFuncDefs(file)
	info := newSnapshotFlow()
	scan.analyzeNode(file, info, sourcePaths)
	if info.unsupported {
		return false
	}
	for name := range info.calls {
		scan.roots[name] = true
	}
	return true
}

func (scan *snapshotScan) processSources(paths []string) bool {
	cwd, _ := os.Getwd()
	seen := make(map[string]bool)
	queue := append([]string(nil), paths...)
	for len(queue) > 0 {
		path := queue[0]
		queue = queue[1:]
		mapped := scan.ctx.mapPath(path)
		if !filepath.IsAbs(mapped) && !isWindowsAbs(mapped) {
			mapped = filepath.Join(cwd, mapped)
		}
		if seen[mapped] {
			continue
		}
		seen[mapped] = true
		data, err := os.ReadFile(mapped)
		if err != nil {
			continue
		}
		file, err := parseScript(string(data), mapped)
		if err != nil {
			return false
		}
		var nested []string
		if !scan.scanScriptFile(file, &nested) {
			return false
		}
		queue = append(queue, nested...)
	}
	return true
}

func (scan *snapshotScan) reachableSupported() bool {
	visited := make(map[string]bool)
	queue := make([]string, 0, len(scan.roots))
	for name := range scan.roots {
		queue = append(queue, name)
	}
	for len(queue) > 0 {
		name := queue[0]
		queue = queue[1:]
		if visited[name] {
			continue
		}
		visited[name] = true
		info, ok := scan.defs[name]
		if !ok {
			continue
		}
		if info.unsupported {
			return false
		}
		for call := range info.calls {
			if !visited[call] {
				queue = append(queue, call)
			}
		}
	}
	return true
}

func scriptSnapshotsSupported(envInfo *shellEnv, ctx pathContext, files ...*syntax.File) bool {
	if envInfo == nil {
		envInfo = &shellEnv{}
	}
	scan := &snapshotScan{
		goos:    ctx.goos,
		entries: envInfo.Cleaned,
		ctx:     ctx,
		defs:    make(map[string]*snapshotFlow),
		roots:   make(map[string]bool),
	}
	var sourcePaths []string
	for _, file := range files {
		if file == nil {
			continue
		}
		if !scan.scanScriptFile(file, &sourcePaths) {
			return false
		}
	}
	if !scan.processSources(sourcePaths) {
		return false
	}
	return scan.reachableSupported()
}
