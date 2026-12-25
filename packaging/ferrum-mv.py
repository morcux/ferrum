#!/usr/bin/env python3
import argparse
import json
import os
import re
import shutil
import sys
import tarfile
import tempfile
import time
from pathlib import Path

HOME = Path.home()
CLAUDE = HOME / ".claude"
PROJECTS = CLAUDE / "projects"
CLAUDE_JSON = HOME / ".claude.json"
HISTORY = CLAUDE / "history.jsonl"
FERRUM = HOME / ".config" / "ferrum"
FERRUM_FILES = [FERRUM / "session.json", FERRUM / "state.json"]
BACKUPS = CLAUDE / "backups"


def slug(path):
    return "".join(c if c.isascii() and c.isalnum() else "-" for c in str(path))


def under(path, root):
    return path == root or path.startswith(root + "/")


def moved(path, src, dst):
    return dst + path[len(src):] if under(path, src) else path


def absolute(path):
    path = os.path.expanduser(path)
    if os.path.isabs(path):
        return os.path.normpath(path)
    base = os.getcwd()
    pwd = os.environ.get("PWD")
    if pwd and os.path.isabs(pwd):
        try:
            if os.path.samefile(pwd, base):
                base = pwd
        except OSError:
            pass
    return os.path.normpath(os.path.join(base, path))


def alive(pid):
    try:
        os.kill(pid, 0)
    except ProcessLookupError:
        return False
    except PermissionError:
        return True
    return True


def transcript_cwd(directory):
    for f in sorted(directory.glob("*.jsonl"), key=lambda p: p.stat().st_mtime, reverse=True):
        try:
            with f.open(encoding="utf-8") as fh:
                for line in fh:
                    try:
                        cwd = json.loads(line).get("cwd")
                    except (ValueError, AttributeError):
                        continue
                    if isinstance(cwd, str):
                        return cwd
        except OSError:
            continue
    return None


def claude_dirs(src):
    found = []
    if not PROJECTS.is_dir():
        return found
    prefix = slug(src)
    for d in sorted(PROJECTS.iterdir()):
        if not d.is_dir() or not d.name.startswith(prefix):
            continue
        cwd = transcript_cwd(d)
        if cwd is None:
            cwd = src if d.name == prefix else None
        if cwd and under(cwd, src):
            found.append((d, cwd))
    return found


def live_users(src):
    users = []
    sessions = CLAUDE / "sessions"
    if sessions.is_dir():
        for f in sessions.glob("*.json"):
            try:
                info = json.loads(f.read_text())
            except (OSError, ValueError):
                continue
            pid, cwd = info.get("pid"), info.get("cwd")
            if isinstance(pid, int) and isinstance(cwd, str) and alive(pid) and under(cwd, src):
                users.append(f"Claude Code (pid {pid}) in {cwd}")
    instances = FERRUM / "instances"
    if instances.is_dir():
        for f in instances.glob("*.json"):
            try:
                pid = int(f.stem)
                roots = json.loads(f.read_text())
            except (OSError, ValueError):
                continue
            roots = roots.get("roots", []) if isinstance(roots, dict) else roots
            hits = [r for r in roots if isinstance(r, str) and under(r, src)]
            if hits and alive(pid):
                users.append(f"Ferrum (pid {pid}) with {', '.join(hits)}")
    return users


def venvs(src):
    found = []
    for name in (".venv", "venv", "env"):
        cfg = src / name / "pyvenv.cfg"
        if cfg.is_file():
            found.append(src / name)
    return found


def path_pattern(src):
    return re.compile(re.escape(src) + r"(?![A-Za-z0-9_.\-])")


def rewrite_value(value, src, dst):
    if isinstance(value, str):
        return moved(value, src, dst)
    if isinstance(value, list):
        return [rewrite_value(v, src, dst) for v in value]
    if isinstance(value, dict):
        return {moved(k, src, dst): rewrite_value(v, src, dst) for k, v in value.items()}
    return value


def write_atomic(path, text):
    fd, tmp = tempfile.mkstemp(dir=path.parent, prefix=f".{path.name}.")
    try:
        with os.fdopen(fd, "w", encoding="utf-8") as fh:
            fh.write(text)
        shutil.copymode(path, tmp)
        os.replace(tmp, path)
    except BaseException:
        if os.path.exists(tmp):
            os.unlink(tmp)
        raise


def rewrite_json_file(path, src, dst):
    if not path.is_file():
        return False
    text = path.read_text(encoding="utf-8")
    data = json.loads(text)
    new = rewrite_value(data, src, dst)
    if new == data:
        return False
    indent = 2 if text.startswith("{\n  ") or text.startswith("[\n  ") else None
    write_atomic(path, json.dumps(new, ensure_ascii=False, indent=indent) + ("\n" if text.endswith("\n") else ""))
    return True


def rewrite_history(src, dst):
    if not HISTORY.is_file():
        return 0
    changed = 0
    out = []
    with HISTORY.open(encoding="utf-8") as fh:
        for line in fh:
            try:
                entry = json.loads(line)
            except ValueError:
                out.append(line)
                continue
            project = entry.get("project")
            if isinstance(project, str) and under(project, src):
                entry["project"] = moved(project, src, dst)
                line = json.dumps(entry, ensure_ascii=False) + "\n"
                changed += 1
            out.append(line)
    if changed:
        write_atomic(HISTORY, "".join(out))
    return changed


def rewrite_transcripts(directory, pattern, dst):
    count = 0
    for f in directory.rglob("*"):
        if not f.is_file() or f.suffix not in (".jsonl", ".json", ".md"):
            continue
        try:
            text = f.read_text(encoding="utf-8")
        except (OSError, UnicodeDecodeError):
            continue
        new = pattern.sub(lambda _: dst, text)
        if new != text:
            write_atomic(f, new)
            count += 1
    return count


def backup(items):
    BACKUPS.mkdir(parents=True, exist_ok=True)
    stamp = time.strftime("%Y%m%d-%H%M%S")
    target = BACKUPS / f"ferrum-mv-{stamp}.tar.gz"
    n = 1
    while target.exists():
        n += 1
        target = BACKUPS / f"ferrum-mv-{stamp}-{n}.tar.gz"
    with tarfile.open(target, "w:gz") as tar:
        for item in items:
            if item.exists():
                tar.add(item, arcname=os.path.relpath(item, HOME))
    return target


def merge_dir(old, new):
    if not new.exists():
        os.rename(old, new)
        return
    for child in old.iterdir():
        dest = new / child.name
        if dest.exists():
            if child.is_dir() and dest.is_dir():
                merge_dir(child, dest)
                continue
            raise SystemExit(f"conflict: {dest} already exists")
        os.rename(child, dest)
    old.rmdir()


def main():
    parser = argparse.ArgumentParser(
        prog="ferrum-mv",
        description="Moves a project folder together with its Claude Code chats and memory and Ferrum's state.",
    )
    parser.add_argument("src")
    parser.add_argument("dst")
    parser.add_argument("-n", "--dry-run", action="store_true", help="only show what would be done")
    parser.add_argument("-y", "--yes", action="store_true", help="don't ask for confirmation")
    parser.add_argument("--force", action="store_true", help="move even if the project is open")
    args = parser.parse_args()

    src = absolute(args.src)
    dst = absolute(args.dst)
    if os.path.isdir(dst):
        dst = os.path.join(dst, os.path.basename(src))
    src_path, dst_path = Path(src), Path(dst)
    aliases = [(src, dst)]
    real_src, real_dst = os.path.realpath(src), os.path.join(os.path.realpath(os.path.dirname(dst)), os.path.basename(dst))
    if real_src != src:
        aliases.append((real_src, real_dst))

    if not src_path.is_dir():
        raise SystemExit(f"no such folder: {src}")
    if dst_path.exists():
        raise SystemExit(f"{dst} already exists")
    if under(os.path.realpath(dst), os.path.realpath(src)):
        raise SystemExit("can't move a folder into itself")
    if os.path.realpath(src) in (os.path.realpath(HOME), "/"):
        raise SystemExit("this folder can't be moved")

    plan = []
    for a_src, a_dst in aliases:
        for d, cwd in claude_dirs(a_src):
            if all(d != p[0] for p in plan):
                plan.append((d, cwd, PROJECTS / slug(moved(cwd, a_src, a_dst))))
    claude_json_hits = []
    if CLAUDE_JSON.is_file():
        try:
            keys = json.loads(CLAUDE_JSON.read_text()).get("projects", {})
            claude_json_hits = [k for k in keys if any(under(k, a) for a, _ in aliases)]
        except ValueError:
            pass
    envs = venvs(src_path)
    users = [u for a, _ in aliases for u in live_users(a)]

    print(f"{src}\n  → {dst}\n")
    if plan:
        print("Claude chats:")
        for d, cwd, new in plan:
            n = len(list(d.glob("*.jsonl")))
            mem = " + memory" if (d / "memory").is_dir() else ""
            print(f"  {cwd}  ({n} chats{mem})")
            print(f"    {d.name}\n    → {new.name}{'  (merged into the existing one)' if new.exists() else ''}")
    else:
        print("This folder has no Claude chats.")
    if claude_json_hits:
        print(f"\nProject settings in ~/.claude.json: {len(claude_json_hits)}")
    print("The prompt history (~/.claude/history.jsonl) and Ferrum's state are updated too.")
    if envs:
        print("\nNote: Python environments break when moved (they contain absolute paths):")
        for e in envs:
            print(f"  {e}  → recreate it: rm -rf {e.name} && uv sync")
    if users:
        print("\nThe project is open now:")
        for u in users:
            print(f"  {u}")
        if not args.force and not args.dry_run:
            raise SystemExit("\nClose these windows/sessions (or use --force) and try again.")

    if args.dry_run:
        return
    if not args.yes:
        if input("\nMove? [y/N] ").strip().lower() not in ("y", "yes"):
            raise SystemExit("cancelled")

    archive = backup([d for d, _, _ in plan] + [CLAUDE_JSON, HISTORY] + FERRUM_FILES)
    print(f"\nBackup: {archive}")

    dst_path.parent.mkdir(parents=True, exist_ok=True)
    shutil.move(src, dst)
    print("Folder moved.")

    for d, _, new in plan:
        merge_dir(d, new)
        count = 0
        for a_src, a_dst in aliases:
            count += rewrite_transcripts(new, path_pattern(a_src), a_dst)
        print(f"Chats: {new.name} (files updated: {count})")

    for a_src, a_dst in aliases:
        if rewrite_json_file(CLAUDE_JSON, a_src, a_dst):
            print("Updated ~/.claude.json")
        changed = rewrite_history(a_src, a_dst)
        if changed:
            print(f"Prompt history entries updated: {changed}")
        for f in FERRUM_FILES:
            if rewrite_json_file(f, a_src, a_dst):
                print(f"Updated {f.relative_to(HOME)}")
    print("\nDone.")


if __name__ == "__main__":
    try:
        main()
    except KeyboardInterrupt:
        sys.exit(130)
