#!/usr/bin/env bash
# Works on this repository and its submodules together: examples, tests and the
# documentation. A change often touches several of them.
#
#   tools/repos.sh status          what has changed, in all of them
#   tools/repos.sh branch          puts every submodule on its branch main
#   tools/repos.sh commit "text"   commits the submodules first, then this one
#   tools/repos.sh push            pushes the submodules first, then this one
#
# The submodule `lang` is left alone.

set -euo pipefail
cd "$(dirname "$0")/.."

mapfile -t modules < <(git config -f .gitmodules --get-regexp '\.path$' | cut -d' ' -f2 | grep -vx lang)
# `lang` is changed in a clone of its own. Here it is only a version.
named=("${modules[@]}" lang)

fail() {
    echo "error: $*" >&2
    exit 1
}

branch_of() {
    git -C "$1" symbolic-ref -q --short HEAD || echo "no branch"
}

# A commit on no branch is easily lost.
need_main() {
    [ "$(branch_of "$1")" = main ] || fail "$1 is on $(branch_of "$1"): run 'tools/repos.sh branch' first"
}

changed() {
    [ -n "$(git -C "$1" status --porcelain)" ]
}

show_status() {
    for m in . "${modules[@]}"; do
        local name=$m ahead
        [ "$m" = . ] && name=bootstrap
        ahead=$(git -C "$m" rev-list --count '@{upstream}..HEAD' 2>/dev/null || echo "?")
        echo "$name ($(branch_of "$m"), $ahead to push)"
        git -C "$m" status --short | sed 's/^/    /'
    done
}

# Moves main to the commit that is checked out. Never drops a commit.
to_main() {
    for m in "${modules[@]}"; do
        [ "$(branch_of "$m")" = main ] && continue
        [ "$(branch_of "$m")" = "no branch" ] || fail "$m is on the branch $(branch_of "$m")"
        if git -C "$m" show-ref -q --verify refs/heads/main &&
            ! git -C "$m" merge-base --is-ancestor main HEAD; then
            fail "$m: main has commits that aren't in the version checked out here"
        fi
        git -C "$m" checkout -q -B main
        if git -C "$m" show-ref -q --verify refs/remotes/origin/main; then
            git -C "$m" branch -q --set-upstream-to=origin/main main
        fi
        echo "$m is on main"
    done
}

commit() {
    [ -n "$1" ] || fail 'a commit needs a text: tools/repos.sh commit "text"'
    for m in "${modules[@]}"; do
        if changed "$m"; then need_main "$m"; fi
    done
    for m in "${modules[@]}" .; do
        if changed "$m"; then
            git -C "$m" add -A
            git -C "$m" commit -q -m "$1"
            echo "$m: $(git -C "$m" log -1 --format='%h %s')"
        fi
    done
}

push() {
    git -C lang fetch -q origin
    for m in "${modules[@]}"; do
        git -C "$m" fetch -q origin
        if ! on_github "$m" HEAD; then
            need_main "$m"
            git -C "$m" push origin main
        fi
    done
    # Who clones this repository needs the versions that it names.
    for m in "${named[@]}"; do
        on_github "$m" "$(git rev-parse "HEAD:$m")" ||
            fail "$m: the version that bootstrap names isn't on GitHub"
    done
    git push origin HEAD
}

on_github() {
    git -C "$1" merge-base --is-ancestor "$2" origin/main 2>/dev/null
}

case "${1:-}" in
    status) show_status ;;
    branch) to_main ;;
    commit) commit "${2:-}" ;;
    push) push ;;
    *) sed -n '2,8s/^# \{0,1\}//p' "$0"; exit 2 ;;
esac
