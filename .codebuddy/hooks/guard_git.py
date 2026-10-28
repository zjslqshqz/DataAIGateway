#!/usr/bin/env python3
"""PreToolUse(Bash) 机械门禁（docs/team-collaboration.md §13）.

只校验**可观测行为**，不校验「是否读过文档」：

* 禁止在 main / master 上 commit；
* 禁止把任何分支推到 main / master（含 refspec、HEAD:main）；
* 禁止强推（-f / --force / --force-with-lease）；
* 禁止 commit --no-verify 绕过门禁；
* cnb pulls post-pull 的 body 必须含「验证」小节（"## 验证"）。

阻止 = stdout 说明 + exit 2（CodeBuddy 把 stdout 作为反馈交给 Agent）。
临时关闭：环境变量 CODEBUDDY_SKIP_GUARD=1。
"""

import json
import os
import re
import shlex
import subprocess
import sys

MAIN_BRANCHES = ("main", "master")


def deny(message: str) -> None:
    print(message)
    sys.exit(2)


def current_branch(cwd: str) -> str:
    """Current branch name, including an unborn branch (fresh repo)."""
    for args in (["symbolic-ref", "--short", "HEAD"], ["rev-parse", "--abbrev-ref", "HEAD"]):
        try:
            out = subprocess.run(
                ["git", *args],
                cwd=cwd,
                capture_output=True,
                text=True,
                timeout=5,
            )
            name = out.stdout.strip()
            if out.returncode == 0 and name and name != "HEAD":
                return name
        except Exception:
            continue
    return ""


def resolve_dir(base: str, path: str) -> str:
    """Resolve `path` against `base`; fall back to `base` when it is not a directory.

    Used for both `cd <dir>` and `git -C <dir>`. Anything we cannot resolve
    (e.g. `cd $SOME_VAR`, `cd -`) keeps the previous directory, so the guard stays
    conservative instead of accidentally judging the wrong repo.
    """
    if not path or path == "-":
        return base
    expanded = os.path.expanduser(path)
    target = expanded if os.path.isabs(expanded) else os.path.join(base, expanded)
    target = os.path.normpath(target)
    return target if os.path.isdir(target) else base


def git_c_dir(argv) -> str:
    """The directory given by `git -C <dir>` (global option), or "" when absent."""
    i = 1
    while i < len(argv):
        token = argv[i]
        if token == "-C":
            return argv[i + 1] if i + 1 < len(argv) else ""
        if token.startswith("-C") and len(token) > 2:
            return token[2:]
        if token in ("-c", "--git-dir", "--work-tree"):
            i += 2
            continue
        if token.startswith("--git-dir=") or token.startswith("--work-tree=") or token == "--no-pager":
            i += 1
            continue
        break
    return ""


def strip_git_globals(argv):
    """Drop global options before the subcommand: -C <dir>, -c k=v, --no-pager."""
    i = 1
    while i < len(argv):
        token = argv[i]
        if token in ("-C", "-c", "--git-dir", "--work-tree"):
            i += 2
            continue
        if token.startswith("--git-dir=") or token.startswith("--work-tree=") or token == "--no-pager":
            i += 1
            continue
        break
    return argv[:1] + argv[i:]


def main() -> None:
    if os.environ.get("CODEBUDDY_SKIP_GUARD") == "1":
        return

    try:
        data = json.load(sys.stdin)
    except Exception:
        return
    if data.get("tool_name") != "Bash":
        return

    command = ((data.get("tool_input") or {}).get("command") or "").strip()
    if not command:
        return
    cwd = data.get("cwd") or os.getcwd()

    # hook 拿到的 cwd 是工具的固定工作目录，不会随命令里的 `cd` 变化：并行 worktree
    # 场景下 `cd /tmp/wt-x && git commit` 会被判成「在主检出提交」。所以按段跟踪
    # `cd` 与 `git -C`，用**该次 git 调用真正所处的目录**判分支。
    branches: dict = {}

    def branch_of(path: str) -> str:
        if path not in branches:
            branches[path] = current_branch(path)
        return branches[path]

    seg_cwd = cwd
    for segment in re.split(r"&&|\|\||;|\n", command):
        try:
            argv = shlex.split(segment)
        except ValueError:
            argv = segment.split()
        while argv and re.match(r"^[A-Za-z_][A-Za-z0-9_]*=", argv[0]):
            argv.pop(0)
        if not argv:
            continue
        if argv[0] in ("cd", "pushd") and len(argv) >= 2:
            seg_cwd = resolve_dir(seg_cwd, argv[1])
            continue
        if len(argv) < 2 or not argv[0].endswith("git"):
            continue
        c_flag = git_c_dir(argv)
        branch = branch_of(resolve_dir(seg_cwd, c_flag) if c_flag else seg_cwd)
        argv = strip_git_globals(argv)
        if len(argv) < 2:
            continue
        sub = argv[1]

        if sub == "commit":
            if branch in MAIN_BRANCHES:
                deny(
                    "规范 §17：禁止直推 main —— 当前分支是 "
                    f"`{branch}`，请先 `git switch -c <type>/<topic>` 再提交。"
                )
            if any(a == "--no-verify" or a.startswith("--no-verify=") for a in argv[2:]):
                deny("规范 §10：禁止 `--no-verify` 绕过提交钩子，门禁结果必须真实。")

        if sub == "push":
            flags = [a for a in argv[2:] if a.startswith("-")]
            if any(a in ("-f", "--force") or a.startswith("--force") for a in flags):
                deny("规范 §17：禁止强推（`-f` / `--force` / `--force-with-lease`）。")
            refspecs = [a for a in argv[2:] if not a.startswith("-")]
            dst = refspecs[1] if len(refspecs) >= 2 else refspecs[0] if refspecs else branch
            if ":" in dst:
                dst = dst.split(":")[-1]
            dst = dst.replace("refs/heads/", "").lstrip("+")
            if dst in MAIN_BRANCHES:
                deny("规范 §17：禁止推送到 main —— 请推分支并用 `cnb pulls post-pull` 开 PR。")

    if "pulls" in command and "post-pull" in command:
        try:
            argv = shlex.split(command)
        except ValueError:
            argv = command.split()
        body = None
        if "--body-file" in argv:
            idx = argv.index("--body-file")
            path = argv[idx + 1] if idx + 1 < len(argv) else ""
            path = path if os.path.isabs(path) else os.path.join(cwd, path)
            try:
                with open(path, encoding="utf-8", errors="replace") as handle:
                    body = handle.read()
            except OSError:
                deny(f"PR body 文件读不到：`{path}`")
        elif "--body" in argv:
            idx = argv.index("--body")
            body = argv[idx + 1] if idx + 1 < len(argv) else ""
        if body is None:
            deny(
                "规范 §10.3：PR 必须附验证证据 —— 请用 `--body-file`（推荐）或 `--body`，"
                "并包含「## 验证」小节（可复现命令 + 输出摘要）。"
            )
        if "验证" not in body and "Verification" not in body:
            deny("规范 §10.3：PR body 缺少「验证」小节（命令 + 输出摘要/未验证项）。")


if __name__ == "__main__":
    main()
