# Test fixture modeled on Claude's real shell snapshot.
# @STUB@ is replaced by each test with a stub binary or script.
shopt -s checkwinsize
shopt -s cmdhist
shopt -u checkhash
shopt -s hostcomplete
shopt -u mailwarn
shopt -u nocaseglob
shopt -s promptvars
shopt -s sourcepath
shopt -s expand_aliases
set -o braceexpand
set -o hashall
set -o interactive-comments
set -o monitor
# rg availability guard omitted so the fixture always uses @STUB@.
function rg {
  if [[ -x @STUB@ ]]; then
    if [[ -n ${ZSH_VERSION:-} || -n ${ZSH_EVAL_CONTEXT:-} ]]; then
      ( ! \builtin jobs -Z \_ 2>/dev/null; ARGV0=rg @STUB@ ${1+"$@"} || \builtin return "$(( $? > 127 ? 2 : $? ))" )
    elif [[ "$OSTYPE" == "msys" ]] || [[ "$OSTYPE" == "cygwin" ]] || [[ "$OSTYPE" == "win32" ]]; then
      ARGV0=rg @STUB@ ${1+"$@"}
    else
      (exec -a rg @STUB@ ${1+"$@"})
    fi
  else if [[ -n ${ZSH_VERSION:-} || -n ${ZSH_EVAL_CONTEXT:-} ]]; then ( ! \builtin jobs -Z \_ 2>/dev/null; command rg ${1+"$@"} || \builtin return "$(( $? > 127 ? 2 : $? ))" ); else command rg ${1+"$@"}; fi; fi
}
# Shadow find/grep with embedded bfs/ugrep
unalias find 2>/dev/null || true
unalias grep 2>/dev/null || true
function find {
  if [[ -x @STUB@ ]]; then
    if [[ " ${1+$*} " == *' -prune '* && " ${1+$*} " == *' -delete '* ]]; then
      echo "find: -prune does nothing with -delete, because -delete visits each folder's contents first. Nothing was deleted. Use -exec rm {} + in place of -delete." >&2; return 2
    fi
  if [[ -n ${ZSH_VERSION:-} || -n ${ZSH_EVAL_CONTEXT:-} ]]; then
    ( ! \builtin jobs -Z \_ 2>/dev/null; ARGV0=bfs @STUB@ -S dfs -regextype findutils-default ${1+"$@"} || \builtin return "$(( $? > 127 ? 2 : $? ))" )
  elif [[ "$OSTYPE" == "msys" ]] || [[ "$OSTYPE" == "cygwin" ]] || [[ "$OSTYPE" == "win32" ]]; then
    ARGV0=bfs @STUB@ -S dfs -regextype findutils-default ${1+"$@"}
  else
    (exec -a bfs @STUB@ -S dfs -regextype findutils-default ${1+"$@"})
  fi
  else if [[ -n ${ZSH_VERSION:-} || -n ${ZSH_EVAL_CONTEXT:-} ]]; then ( ! \builtin jobs -Z \_ 2>/dev/null; command find ${1+"$@"} || \builtin return "$(( $? > 127 ? 2 : $? ))" ); else command find ${1+"$@"}; fi; fi
}
function grep {
  local _cc_a _cc_s || return 2
  \builtin unset _cc_a _cc_s || return 2
  local +i _cc_a _cc_s
  case abc in ?[!a]*) _cc_s=y ;; esac
  [[ -n ${_cc_s:-} ]] || \builtin return 2
  for _cc_a in ${1+"$@"}; do
    case "$_cc_s$_cc_a" in
      y--) break ;;
      n--) ;;
      ?-?*) if [[ -L "./${_cc_a%%/*}" || -e "./${_cc_a%%/*}" ]]; then
          _cc_s=$(printf 'grep: %s: not run: a file here has the name of this option; put ./ before file names (./* for *), or spell the option another way\n' "$_cc_a" >&2) || true; \builtin return 2; fi
        _cc_s=n; [[ -z "${_cc_a##-*[!EFGHLPRchilnoqrsvwx]*}" ]] || _cc_s=y ;;
      *) _cc_s=y ;;
    esac
  done
  for _cc_a in ${1+"$@"}; do
    case "$_cc_a" in -*-decompress|-*-fuzzy|-*-fuzzy=*|-*-hexdump|-*-hexdump=*|-*-filter*|-*-pager*|-*-view*|-*-format-open*|-*-config*|---*|-@*|-*-save-config*|-[Zz]*|-[!-]*[Zz]*|--null|--null-data) if [[ -n ${ZSH_VERSION:-} || -n ${ZSH_EVAL_CONTEXT:-} ]]; then ( ! \builtin jobs -Z \_ 2>/dev/null; command grep ${1+"$@"} || \builtin return "$(( $? > 127 ? 2 : $? ))" ); else command grep ${1+"$@"}; fi; return ;; esac
  done
  local _cc_w _cc_m _cc_o _cc_y || return 2
  \builtin unset _cc_w _cc_m _cc_o _cc_y || return 2
  local +i _cc_w _cc_m _cc_o _cc_y
  _cc_m= _cc_o= _cc_y=
  for _cc_w in ${1+"$@"}; do
    case "$_cc_w" in -P*|-[!-]*P*|--perl*|*$'\r'*) _cc_y=n ;; *'^'*'$'*) _cc_y=${_cc_y:-y} ;; esac
    if [[ -n $_cc_o ]]; then [[ $_cc_o == -- ]] || _cc_o=; else
      case "$_cc_w" in --) _cc_o=-- ;; -[ef]|-[!-]*[ef]|--file|--regexp) _cc_o=1 ;; esac
      case "$_cc_w" in --*ignore-files*|--*hidden|--perl*|-P*|-[!-]*P*) _cc_m="$_cc_m u" ;; esac
      case "$_cc_w" in --*recursive|--dir*|-[dDrR]*|-[!-]*[rR]*) _cc_m="$_cc_m k" ;; esac
      case "$_cc_w" in --*recursive|-[rR]*|-[!-]*[rR]*|--dir*=rec*) _cc_m="$_cc_m w" ;; esac
      case "$_cc_w" in --ext*|--fix*|-[EF]*|-[!-]*[EF]*) _cc_m="$_cc_m e" ;; esac
      case "$_cc_w" in --inv*|-v*|-[!-]*v*) _cc_m="$_cc_m v" ;; esac
      case "$_cc_w" in --quiet|--silent|-q*|-[!-]*q*) _cc_m="$_cc_m q" ;; esac
      case "$_cc_w" in --files-with*|-[lL]*|-[!-]*[lL]*) _cc_m="$_cc_m l" ;; esac
      case "$_cc_w" in --file|--file=*) _cc_m="$_cc_m f" ;; -f*|-[!-]*f*) [[ ${_cc_w%%f*} == *[eABCmdD]* ]] || _cc_m="$_cc_m f" ;; esac
    fi
    [[ $_cc_m == *a* ]] || case "$_cc_w" in '$'[!\\\)\|]*|*[!\\]'$'[!\\\)\|]*|*[!\\\[\(\|]'^'*) _cc_m="$_cc_m a" ;; esac
  done
  [[ $_cc_m != *v* || ! /dev/fd/1 -ef /dev/null ]] || _cc_m="$_cc_m q"
  case "$_cc_m" in *e*) _cc_m="${_cc_m//a/}" ;; esac
  case "$_cc_m" in *w*) _cc_m=w ;; *[uk]*) _cc_m= ;; esac
  case "$_cc_m" in *f*|*a*|*v*[ql]*|*[ql]*v*) if [[ -n ${ZSH_VERSION:-} || -n ${ZSH_EVAL_CONTEXT:-} ]]; then ( ! \builtin jobs -Z \_ 2>/dev/null; command grep ${1+"$@"} || \builtin return "$(( $? > 127 ? 2 : $? ))" ); else command grep ${1+"$@"}; fi; return ;; esac
  if [[ -x @STUB@ ]]; then
    case "$_cc_m" in w) ;; *l*) set -- -J1 --directories=read ${1+"$@"} ;; *) set -- -J1 ${1+"$@"} ;; esac
    [[ $_cc_y != y ]] || set -- -Y ${1+"$@"}
  if [[ -n ${ZSH_VERSION:-} || -n ${ZSH_EVAL_CONTEXT:-} ]]; then
    ( ! \builtin jobs -Z \_ 2>/dev/null; if local +r -x BUN_ENABLE_CRASH_REPORTING 2>/dev/null; then BUN_ENABLE_CRASH_REPORTING=0; fi; ARGV0=ugrep @STUB@ -G --ignore-files --hidden -I --encoding=UTF-8 --exclude-dir=.git --exclude-dir=.svn --exclude-dir=.hg --exclude-dir=.bzr --exclude-dir=.jj --exclude-dir=.sl ${1+"$@"} || \builtin return "$(( $? > 127 ? 2 : $? ))" )
  elif [[ "$OSTYPE" == "msys" ]] || [[ "$OSTYPE" == "cygwin" ]] || [[ "$OSTYPE" == "win32" ]]; then
    ARGV0=ugrep @STUB@ -G --ignore-files --hidden -I --encoding=UTF-8 --exclude-dir=.git --exclude-dir=.svn --exclude-dir=.hg --exclude-dir=.bzr --exclude-dir=.jj --exclude-dir=.sl ${1+"$@"}
  else
    (if local +r -x BUN_ENABLE_CRASH_REPORTING 2>/dev/null; then BUN_ENABLE_CRASH_REPORTING=0; fi; exec -a ugrep @STUB@ -G --ignore-files --hidden -I --encoding=UTF-8 --exclude-dir=.git --exclude-dir=.svn --exclude-dir=.hg --exclude-dir=.bzr --exclude-dir=.jj --exclude-dir=.sl ${1+"$@"})
  fi
  else if [[ -n ${ZSH_VERSION:-} || -n ${ZSH_EVAL_CONTEXT:-} ]]; then ( ! \builtin jobs -Z \_ 2>/dev/null; command grep ${1+"$@"} || \builtin return "$(( $? > 127 ? 2 : $? ))" ); else command grep ${1+"$@"}; fi; fi
}
