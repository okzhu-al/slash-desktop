"""Phase H maintenance command. Work only on a copy owned by this batch."""

import argparse
import ctypes
import getpass
import hashlib
import json
import os
from pathlib import Path
import shutil
import sys
import tempfile
import uuid
from contextlib import contextmanager

sys.dont_write_bytecode = True
from vault_inventory import METADATA, path_key, portable, scan, signature
from vault_preview import history, authorized, fetch_team, fingerprint, generate


def require(condition, message):
    if not condition:
        raise ValueError(message)


def sync_dir(path):
    if os.name == "posix":
        fd = os.open(path, os.O_RDONLY)
        try:
            os.fsync(fd)
        finally:
            os.close(fd)


def write(path, value):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as stream:
        stream.write(json.dumps(value, sort_keys=True, ensure_ascii=True).encode())
        stream.flush()
        os.fsync(stream.fileno())
    os.replace(stream.name, path)
    sync_dir(path.parent)


def move(src, dst):
    # Directory publication must never replace even an empty third-party directory.
    require(
        not any(path_key(p.name) == path_key(dst.name) for p in dst.parent.iterdir()),
        "destination already occupied",
    )
    if sys.platform == "darwin":
        libc = ctypes.CDLL(None, use_errno=True)
        if libc.renamex_np(os.fsencode(src), os.fsencode(dst), 4):
            err = ctypes.get_errno()
            raise OSError(err, os.strerror(err), str(dst))
    elif os.name == "nt":
        os.rename(src, dst)
    else:
        raise ValueError("exclusive directory rename unsupported on this platform")
    sync_dir(dst.parent)
    sync_dir(src.parent)


@contextmanager
def exclusive(batch):
    with (batch / "lock").open("a+b") as f:
        if os.name == "nt":
            import msvcrt

            msvcrt.locking(f.fileno(), msvcrt.LK_NBLCK, 1)
        else:
            import fcntl

            fcntl.flock(f, fcntl.LOCK_EX | fcntl.LOCK_NB)
        yield


def inventory(root, *, content_only=False):
    with tempfile.TemporaryDirectory() as temp:
        rows, _, _, _, errors, _ = scan(root, Path(temp))
    require(not errors, "unreadable or unstable source")
    if content_only:
        return fingerprint(
            [
                (p, r.get("kind"), r.get("sha256"), r.get("link"))
                for p, r in sorted(rows.items())
            ]
        )
    return fingerprint(
        [
            (p, r.get("stat"), r.get("sha256"), r.get("link"), r.get("error"))
            for p, r in sorted(rows.items())
        ]
    )


def digest(path):
    with path.open("rb") as f:
        h = hashlib.sha256()
        for block in iter(lambda: f.read(1048576), b""):
            h.update(block)
        return h.hexdigest()


def legacy_team_ids(source):
    config = source / ".slash"
    require(config.is_dir() and not config.is_symlink(), "no legacy team source")
    require(not os.path.lexists(config / "sync-service.json"), "0.2 vault cannot enter legacy split")
    evidence = {}
    for item in config.iterdir():
        if item.name in METADATA or (item.name.startswith("team_sync_") and item.suffix == ".json"):
            require(item.is_file() and not item.is_symlink(), "invalid legacy team evidence")
            evidence[item.name] = json.loads(item.read_text())
    _, historical_teams, _, _, errors, _ = history(evidence)
    require(historical_teams and not errors, "no verified legacy team identity; split refused")
    return historical_teams


def prepare(source, parent, remotes):
    require(not source.is_symlink(), "provide the physical source directory")
    source = source.resolve(strict=True)
    parent = parent.resolve(strict=True)
    require(parent != source and source not in parent.parents, "batch inside source")
    historical_teams = legacy_team_ids(source)
    scopes = remotes()
    require(set(scopes) == historical_teams, "server teams must match the source's legacy teams")
    batch = Path(tempfile.mkdtemp(prefix="slash-H-", dir=parent))
    work = batch / "vaults"
    work.mkdir(mode=0o700)
    root = work / source.name
    initial = inventory(source)
    shutil.copytree(source, root, symlinks=True)
    require(
        inventory(root, content_only=True) == inventory(source, content_only=True)
        and inventory(source) == initial,
        "source changed during isolated import",
    )
    require(not (root / ".slash").is_symlink(), "linked metadata")
    (root / ".slash").mkdir(exist_ok=True)
    require(not (root / ".slash/migration.json").is_symlink(), "linked journal")
    if not (root / ".slash/migration.json").exists():
        write(root / ".slash/migration.json", {"batch": batch.name})
    plan = generate(root, scopes)
    require(
        len(plan["scopeFingerprints"]) == len(plan["teams"]), "missing team evidence"
    )
    require(
        not plan["issues"] and not plan["missingReferences"],
        "preview requires review before staging",
    )
    write(batch / "preview.json", plan)
    write(
        batch / "journal.json",
        {
            "phase": "copy",
            "previewSha256": digest(batch / "preview.json"),
            "batch": batch.name,
            "roots": plan["targetRoots"],
            "opened": [],
        },
    )
    return batch


def tree(root):
    result = {}
    for p in root.rglob("*"):
        require(not p.is_symlink(), "link in staged output")
        result[p.relative_to(root).as_posix()] = (
            "directory" if p.is_dir() else digest(p)
        )
    return result


def stage(batch, source, preview, remotes, checkpoint):
    scratch = Path(tempfile.mkdtemp(prefix="stage-", dir=batch))
    states = {}
    held = []
    new_notes = []
    require(
        shutil.disk_usage(batch).free
        > sum(
            r["stat"][3] * len(r["targets"])
            for r in preview["entries"]
            if r.get("kind") == "file"
        ),
        "insufficient staging space",
    )
    names = {Path(v).name: Path(v).name for v in preview["targetRoots"].values()}
    usernames = {r["username"] for r in remotes.values()}
    if len(usernames) == 1:
        names[Path(preview["targetRoots"]["personal"]).name] = usernames.pop()
    for key in preview["targetRoots"]:
        root = scratch / key
        config = root / ".slash"
        config.mkdir(parents=True)
        stat = root.stat()
        physical = (
            f"{stat.st_dev:x}-{stat.st_ino:x}"
            if os.name != "nt"
            else f"{stat.st_dev:x}-{stat.st_ino:016x}"
        )
        if sys.platform == "darwin":
            # Same volume UUID and inode format as Desktop's directory_key.
            attrs = (ctypes.c_uint32 * 6)(5, 0, 0x80040000, 0, 0, 0)
            reply = ctypes.create_string_buffer(20)
            libc = ctypes.CDLL(None, use_errno=True)
            if libc.getattrlist(os.fsencode(root), ctypes.byref(attrs), reply, len(reply), 0):
                raise OSError(ctypes.get_errno(), "Cannot read destination volume UUID")
            volume = uuid.UUID(bytes=reply.raw[4:])
            require(volume.int and int.from_bytes(reply.raw[:4], sys.byteorder) == 20, "missing volume UUID")
            physical = f"vol-{volume}-{stat.st_ino:x}"
        identity = str(uuid.uuid4())
        (config / "local-vault-id").write_text(identity + "|" + physical)
        record = {"localVaultId": identity + "-" + physical, "service": "personalCloud"}
        if key != "personal":
            remote = remotes[key]
            record.update(
                service="slashServer",
                serverUrl=remote["server"],
                userId=remote["user"],
                vaultId=key,
                teamName=remote["name"],
                username=remote["username"],
            )
        write(config / "sync-service.json", record)
        write(config / "migration.json", {"batch": batch.name})
        write(
            config / "split-vaults.json",
            {
                "batch": batch.name,
                "siblings": list(names),
                "names": names,
            },
        )
        if key == "personal":
            write(config / "split-origin.json", {"batch": batch.name})
        baseline = {}
        inherited_assets = {}
        for row in preview["entries"]:
            if key not in row["destinations"]:
                continue
            dest = row["destinations"][key]
            p = root / dest
            require(
                portable(dest)
                and root in p.parents
                and (
                    not dest.startswith(".slash/")
                    or dest == ".slash/assets"
                    or dest.startswith(".slash/assets/")
                ),
                "unsafe destination",
            )
            if row["kind"] == "directory":
                p.mkdir(parents=True, exist_ok=True)
                continue
            if key != "personal" and row.get("fileId"):
                require(
                    dest not in remote["files"] or dest in remote["hashes"],
                    "server lacks migration content digest",
                )
                current = remote["hashes"].get(dest)
                new = (
                    dest not in remote["files"]
                    and row["fileId"] not in remote["files"].values()
                    and not row.get("baseline")
                    and row["disposition"] == "team-conflict"
                    and authorized(remote["scope"], dest)
                )
                previous = row.get("baseline", {})
                safe_edit = (
                    current
                    and current == previous.get("team_hash")
                    and remote["editors"].get(dest) == remote["user"]
                    and previous.get("file_id") == row["fileId"]
                    and previous.get("local_snapshot")
                    and previous["local_snapshot"]
                    not in (row["sha256"], row["sha256"][:16])
                )
                if safe_edit:
                    baseline[dest] = {
                        "file_id": row["fileId"],
                        "team_hash": current,
                        "local_snapshot": previous["local_snapshot"],
                    }
                elif new:
                    new_notes.append(
                        {
                            "team": key,
                            "destination": dest,
                            "fileId": row["fileId"],
                            "sha256": row["sha256"],
                        }
                    )
                elif current not in (row["sha256"], row["sha256"][:16]):
                    # Keep the complete offline version in the recovery source. Never seed
                    # an unverified local edit into the first normal team negotiation.
                    held.append(
                        {
                            "team": key,
                            "path": row["path"],
                            "destination": dest,
                            "sha256": row["sha256"],
                            "remoteHash": current,
                            "reason": "offline or divergent version retained in original",
                        }
                    )
                    continue
                else:
                    baseline[dest] = {
                        "file_id": row["fileId"],
                        "team_hash": current,
                        "local_snapshot": current,
                    }
            if key != "personal" and dest.startswith(("assets/", ".slash/assets/")):
                inherited_assets[dest] = row["sha256"]
            p.parent.mkdir(parents=True, exist_ok=True)
            require(not p.exists(), "duplicate destination")
            shutil.copyfile(source / row["path"], p)
            require(digest(p) == row["sha256"], "staged checksum mismatch")
            checkpoint("copied-file")
        if inherited_assets:
            write(config / "split-assets.json", inherited_assets)
        if baseline:
            write(config / "org-sync-state.json", baseline)
        for p in root.rglob("*"):
            if p.is_file():
                with p.open("r+b") as f:
                    os.fsync(f.fileno())
        for p in sorted(root.rglob("*"), reverse=True):
            if p.is_dir():
                sync_dir(p)
        sync_dir(root)
        states[key] = tree(root)
    sync_dir(scratch)
    return scratch, states, held, new_notes


def load_batch(batch):
    require(
        batch.is_absolute()
        and batch == batch.resolve()
        and not (batch / "vaults").is_symlink(),
        "invalid isolated batch",
    )
    j = json.loads((batch / "journal.json").read_text())
    plan = json.loads((batch / "preview.json").read_text())
    require(
        j["batch"] == batch.name and j["roots"] == plan["targetRoots"],
        "journal identity mismatch",
    )
    require(
        plan["evidenceFingerprint"]
        == fingerprint({k: v for k, v in plan.items() if k != "evidenceFingerprint"}),
        "modified preview",
    )
    roots = {k: Path(v) for k, v in j["roots"].items()}
    require(
        all(
            p.parent == batch / "vaults" and not p.is_symlink() for p in roots.values()
        ),
        "target outside batch",
    )
    if "staging" in j:
        name = j["staging"]
        require(
            name.startswith("stage-")
            and portable(name)
            and "/" not in name
            and not (batch / name).is_symlink(),
            "invalid staging directory",
        )
    return j, plan, roots


def rollback(batch):
    with exclusive(batch):
        j, plan, roots = load_batch(batch)
        require(
            not j["opened"] and not j.get("activating"),
            "sync enabled; rollback requires remote reconciliation",
        )
        archive = batch / "original"
        journal = batch / "journal.json"
        if j["phase"] == "rolled-back":
            return
        if j["phase"] != "rolling-back":
            j["phase"] = "rolling-back"
            write(journal, j)
        if archive.exists():
            require(
                inventory(archive) == plan["sourceFingerprint"],
                "recovery source changed",
            )
            for key, path in roots.items():
                if path.exists():
                    require(
                        tree(path) == j["states"][key],
                        "occupied or modified rollback target",
                    )
                    move(path, batch / ("withdrawn-" + key))
            move(archive, roots["personal"])
        require(
            inventory(roots["personal"]) == plan["sourceFingerprint"],
            "old source not restored",
        )
        j["phase"] = "rolled-back"
        write(journal, j)


def grant_fingerprint(remote):
    return fingerprint(
        {key: remote[key] for key in ("scope", "server", "user", "name", "username")}
    )


def advance(batch, remotes, enable=None, checkpoint=lambda step: None):
    with exclusive(batch):
        journal = batch / "journal.json"
        j, plan, roots = load_batch(batch)
        require(j["phase"] not in ("rolling-back", "rolled-back"), "batch rolled back")
        require(
            not j.get("activating") or j["activating"] == enable,
            "resume interrupted activation first",
        )
        source = roots["personal"]
        archive = batch / "original"

        def save(phase):
            j["phase"] = phase
            write(journal, j)
            checkpoint(phase)

        def verify():
            original = archive if archive.exists() else source
            require(legacy_team_ids(original) == set(plan["teams"]), "batch does not match legacy team source")
            current = remotes()
            require(
                set(current) == set(plan["scopeFingerprints"]),
                "team evidence missing or unexpected",
            )
            for team, remote in current.items():
                if team in j["opened"]:
                    require(
                        grant_fingerprint(remote) == j["grants"][team],
                        "membership changed after activation",
                    )
                else:
                    require(
                        fingerprint(remote) == plan["scopeFingerprints"][team],
                        "team identity, permission or remote tree changed",
                    )
            require(
                inventory(original) == plan["sourceFingerprint"],
                "source fingerprint changed",
            )
            info = signature(original.stat())
            require(
                (
                    info[:2] == plan["sourceIdentity"][:2]
                    if archive.exists()
                    else info == plan["sourceIdentity"]
                ),
                "source directory replaced or modified",
            )
            return current

        if j["phase"] == "copy":
            current = verify()
            require(
                generate(source, current) == plan, "preview stale or target occupied"
            )
            scratch, states, held, new_notes = stage(
                batch, source, plan, current, checkpoint
            )
            j.update(
                staging=scratch.name,
                states=states,
                recoveryItems=held,
                newOrganizationNotes=new_notes,
                grants={
                    team: grant_fingerprint(remote) for team, remote in current.items()
                },
            )
            j["identities"] = {
                key: [(scratch / key).stat().st_dev, (scratch / key).stat().st_ino]
                for key in roots
            }
            save("staged")
        scratch = batch / j["staging"]
        if j["phase"] in ("staged", "publishing"):
            verify()
            for key, path in roots.items():
                staged = scratch / key
                if staged.exists():
                    require(tree(staged) == j["states"][key], "staged output changed")
                    if key != "personal" or archive.exists():
                        require(not os.path.lexists(path), "target occupied")
                else:
                    require(
                        archive.exists() and tree(path) == j["states"][key],
                        "published output changed",
                    )
            save("publishing")
            if not archive.exists():
                move(source, archive)
                checkpoint("archived")
            for key, path in roots.items():
                verify()
                if (scratch / key).exists():
                    move(scratch / key, path)
                    checkpoint("published-" + key)
            save("sealed")
        if enable and enable not in j["opened"]:
            require(enable in roots, "unknown destination")
            if enable == "personal":
                require(
                    set(roots) - {"personal"} <= set(j["opened"]),
                    "enable organizations first",
                )
            verify()
            root = roots[enable]
            require(
                [root.stat().st_dev, root.stat().st_ino] == j["identities"][enable],
                "destination directory replaced",
            )
            marker = root / ".slash/migration.json"
            # Persist activation intent before removing the normal Desktop startup fence.
            if j.get("activating") != enable or marker.exists():
                require(
                    tree(root) == j["states"][enable], "target changed before enable"
                )
                j["activating"] = enable
                write(journal, j)
                marker.unlink()
                sync_dir(marker.parent)
            j["opened"].append(enable)
            j.pop("activating", None)
            save("active" if len(j["opened"]) == len(roots) else "sealed")
        return j


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=["prepare", "resume", "enable", "rollback"])
    parser.add_argument("path", type=Path)
    parser.add_argument(
        "--outside",
        type=Path,
        help="existing isolated, non-synced parent for the batch",
    )
    parser.add_argument("--destination")
    parser.add_argument(
        "--team",
        nargs=3,
        action="append",
        default=[],
        metavar=("TEAM", "SERVER", "USER"),
    )
    args = parser.parse_args()
    credentials = [(*v, getpass.getpass("Session token: ")) for v in args.team]

    def fresh():
        return {t: fetch_team(s, t, u, p) for t, s, u, p in credentials}

    if args.action == "prepare":
        require(args.outside is not None, "provide --outside")
        print(prepare(args.path, args.outside, fresh))
    elif args.action == "rollback":
        rollback(args.path.resolve(strict=True))
    else:
        require(args.action != "enable" or args.destination, "provide --destination")
        print(
            advance(
                args.path.resolve(strict=True),
                fresh,
                args.destination if args.action == "enable" else None,
            )["phase"]
        )


if __name__ == "__main__":
    main()
