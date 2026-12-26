"""Operator-only 0.1.23 upgrade. Never called from product startup or installation."""

import argparse
import ctypes
import errno
import fcntl
import socket
import re
import hashlib
import json
import os
import shutil
import sqlite3
import stat
import sys
import tomllib
from contextlib import chdir, ExitStack, closing, contextmanager
from pathlib import Path

from configuration import convert
from disposition import apply_review, review_template

DATABASES = ("data/talos.db", "data/worker/execution.sqlite")
LEDGER = "upgrades/state.json"
ROOT = Path(__file__).resolve().parents[6]
TEMPLATE = ROOT / "conf/talos-prod.yaml"
VERSION = tomllib.loads((ROOT / "talos-rs/Cargo.toml").read_text())["workspace"][
    "package"
]["version"]


def check(condition, reason):
    if not condition:
        raise ValueError(reason)


def write_json(path, obj):
    with path.open("x") as stream:
        json.dump(obj, stream, sort_keys=True)
        stream.flush()
        os.fsync(stream.fileno())


def stale_browser_socket(home, path):
    relative = path.relative_to(home).as_posix()
    if (
        not re.fullmatch(r"browser/ipc/[0-9a-f]{32}/mcp[.]sock", relative)
        or not path.is_socket()
    ):
        return False
    # The rollback directory can exceed the Unix socket address length.
    with chdir(path.parent), socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as probe:
        probe.setblocking(False)
        check(
            probe.connect_ex(path.name) == errno.ECONNREFUSED,
            "browser socket still active",
        )
    return True


def inventory(root):
    files = {}
    for path in (root, *root.rglob("*")):
        meta = path.lstat()
        if stat.S_ISSOCK(meta.st_mode) and stale_browser_socket(root, path):
            continue
        entry = {"mode": meta.st_mode, "uid": meta.st_uid, "gid": meta.st_gid}
        if path.is_symlink():
            entry["link"] = os.readlink(path)
        elif stat.S_ISREG(meta.st_mode):
            with path.open("rb") as stream:
                entry["sha256"] = hashlib.file_digest(stream, "sha256").hexdigest()
            entry["size"] = meta.st_size
        else:
            check(stat.S_ISDIR(meta.st_mode), "unsupported file")
        files[str(path.relative_to(root))] = entry
    return files


@contextmanager
def locked(home):
    with ExitStack() as stack:
        for name in ("upgrades/.lock", "upgrades/clients.lock"):
            path = home / name
            check(path.resolve(strict=True) == path and path.is_file(), "invalid lock")
            stream = stack.enter_context(path.open("rb"))
            fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
            check(
                os.path.samestat(os.fstat(stream.fileno()), path.stat()), "home changed"
            )
        yield


def verify_db(path):
    with closing(
        sqlite3.connect(path.as_uri() + "?mode=ro&immutable=1", uri=True)
    ) as db:
        check(
            db.execute("PRAGMA integrity_check").fetchall() == [("ok",)],
            "database integrity",
        )
        check(db.execute("PRAGMA foreign_key_check").fetchone() is None, "foreign keys")


def snapshot(path):
    """Replay committed WAL frames only on the disposable restore, never on the source."""
    dest = path.with_suffix(".snapshot")
    check(
        all(
            not os.path.lexists(str(dest) + suffix)
            for suffix in ("", "-wal", "-shm", "-journal")
        ),
        "snapshot collision",
    )
    with (
        closing(sqlite3.connect(path.as_uri() + "?mode=ro", uri=True)) as src,
        closing(sqlite3.connect(dest)) as out,
    ):
        src.backup(out)
        out.execute("PRAGMA journal_mode=DELETE")
    verify_db(dest)
    shutil.copymode(path, dest)
    for suffix in ("-shm", "-wal", "-journal"):
        Path(str(path) + suffix).unlink(missing_ok=True)
    dest.replace(path)


def exchange(home, other):
    """Exchange two same-volume directories atomically, including their locked inodes."""
    libc = ctypes.CDLL(None, use_errno=True)
    if sys.platform == "darwin":
        status = libc.renamex_np(
            os.fsencode(home), os.fsencode(other), 2
        )  # RENAME_SWAP
    elif sys.platform == "linux":
        status = libc.renameat2(-100, os.fsencode(home), -100, os.fsencode(other), 2)
    else:
        raise RuntimeError("atomic directory exchange unavailable")
    if status:
        raise OSError(ctypes.get_errno(), "home exchange failed")


def clone(source, target):
    if source.is_dir():
        shutil.copytree(
            source,
            target,
            symlinks=True,
            ignore=lambda folder, names: [
                name
                for name in names
                if name == "mcp.sock"
                and stale_browser_socket(source, Path(folder) / name)
            ],
        )
    else:
        shutil.copy2(source, target)


def prepare(home, run, extras, config, tls_verified, importer, review=None):
    check(VERSION in {"0.1.24", "0.1.24-SNAPSHOT"}, "incorrect build")
    db_files = [
        db + suffix
        for db in DATABASES
        for suffix in ("", "-wal", "-shm", "-journal", ".snapshot")
    ]
    for name in (
        *db_files,
        LEDGER,
        "logs",
        "auth",
        "conf/talos.yaml",
        "conf/talos.yaml.template",
    ):
        path = home / name
        check(path.resolve() == path, "indirect migration path")
    ledger = json.loads((home / LEDGER).read_text())
    check(
        ledger["product_version"] == "0.1.23" and not ledger.get("pending_version"),
        "version",
    )
    sources = [home, *extras]
    if config:
        sources.append(config)
    for path in sources[1:]:
        check(
            not path.is_relative_to(home) and not run.is_relative_to(path),
            "overlapping paths",
        )
    manifest = [{"source": str(path), "files": inventory(path)} for path in sources]
    size = sum(f.get("size", 0) for item in manifest for f in item["files"].values())
    check(shutil.disk_usage(run).free > size * 4, "insufficient disk space")
    write_json(run / "manifest.json", manifest)
    restored = run / "restored"
    for index, (path, item) in enumerate(zip(sources, manifest)):
        backup = run / f"backup-{index}"
        clone(path, backup)
        check(inventory(backup) == item["files"], "backup verification")
        dest = restored if index == 0 else run / f"restore-{index}"
        clone(backup, dest)
        check(inventory(dest) == item["files"], "restore verification")
    for db in DATABASES:
        snapshot(restored / db)
    stage = run / "stage"
    clone(restored, stage)
    for db in DATABASES:
        (stage / db).unlink()
    # Keep the independent copies created by clone, including SQLite sidecars.
    for directory in ("data", "conf", "logs"):
        for path in (home / directory).glob("talos-connections.*"):
            check(
                path.is_file() and not path.is_symlink(),
                "unsupported Connections resource",
            )
    try:
        pending = convert(
            home,
            stage,
            config=run / f"restore-{len(sources) - 1}" if config else None,
            tls_verified=tls_verified,
        )
    except Exception:
        pending = ["resolve-configuration"]
    if (stage / ".computer-enrollment.json").exists():
        pending.append("resolve-enrollment")
    shutil.copyfile(TEMPLATE, stage / "conf/talos.yaml.template")
    report = importer(restored, stage)
    report["pending"].extend(pending)
    check(
        all(inventory(path) == item["files"] for path, item in zip(sources, manifest)),
        "source changed during upgrade",
    )
    template = review_template(manifest, report, restored)
    if review:
        write_json(run / "unreviewed-report.json", report)
        apply_review(template, report, review)
    elif template["items"]:
        report["review"] = template
    write_json(run / "report.json", report)
    if report["pending"]:
        return report
    check(
        all(
            row["outcome"] in {"read_only", "imported", "retired"}
            and (row["outcome"] == "retired" or not row["reasons"])
            for row in report["sessions"].values()
        ),
        "incomplete dispositions",
    )
    target = stage / DATABASES[0]
    if Path(str(target) + "-wal").exists():
        snapshot(target)
    verify_db(target)
    write_json(run / "ready.json", {"version": VERSION, "files": inventory(stage)})
    return report


def switch(home, run, rollback):
    manifest = json.loads((run / "manifest.json").read_text())
    check(Path(manifest[0]["source"]) == home, "wrong home")
    stage = run / "stage"
    with locked(stage):
        if rollback:
            check(
                inventory(stage) == manifest[0]["files"], "unexpected rollback source"
            )
            check((home / LEDGER).is_file(), "missing active state")
        else:
            for index, item in enumerate(manifest):
                check(
                    inventory(run / f"backup-{index}") == item["files"],
                    "backup changed",
                )
                check(
                    inventory(Path(item["source"])) == item["files"], "stale preflight"
                )
            ready = json.loads((run / "ready.json").read_text())
            check(
                ready["version"] == VERSION and inventory(stage) == ready["files"],
                "stale stage",
            )
            check(
                not json.loads((run / "report.json").read_text())["pending"], "pending"
            )
        exchange(home, stage)
        try:
            if not rollback:
                verify_db(home / DATABASES[0])
                marker = home / LEDGER
                state = json.loads(marker.read_text())
                state.update(product_version=VERSION, tasks={})
                temp = marker.with_suffix(".next")
                write_json(temp, state)
                temp.replace(marker)
        except BaseException:
            exchange(home, stage)
            raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["prepare", "activate", "rollback"])
    parser.add_argument("--home", type=Path, required=True)
    parser.add_argument(
        "--run", type=Path, required=True, help="private sibling of home"
    )
    parser.add_argument("--backup", action="append", type=Path, default=[])
    parser.add_argument("--config", type=Path, help="external config to internalize")
    parser.add_argument("--tls-verified", action="store_true")
    parser.add_argument("--review", type=Path)
    args = parser.parse_args()
    if args.review and args.action != "prepare":
        parser.error("--review applies only to prepare")
    os.umask(0o077)
    home = args.home.resolve(strict=True)
    run = args.run.absolute()
    check(
        run.parent == home.parent and run != home and not run.is_symlink(),
        "invalid run path",
    )
    with locked(home):
        if args.action == "prepare":
            from database import import_database

            run.mkdir(mode=0o700)
            report = prepare(
                home,
                run,
                [p.resolve(strict=True) for p in args.backup],
                args.config.resolve(strict=True) if args.config else None,
                args.tls_verified,
                import_database,
                args.review,
            )
            print(
                f"Sessions: {len(report['sessions'])}, pending: {len(report['pending'])}"
            )
            return 2 if report["pending"] else 0
        check(
            not run.stat().st_mode & 0o077 and run.stat().st_uid == os.getuid(),
            "unsafe run",
        )
        switch(home, run, args.action == "rollback")
    return 0


if __name__ == "__main__":
    try:
        sys.exit(main())
    except Exception as error:
        # Configuration parsers and SQL errors may include secrets or conversation data.
        print(
            f"Offline upgrade stopped ({type(error).__name__}). Inspect the private run.",
            file=sys.stderr,
        )
        sys.exit(1)
