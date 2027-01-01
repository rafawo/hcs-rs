"""Makes the disks that the tests of `layers::linux` read: ext4 file systems
that Linux and its overlayfs wrote. Needs Linux, root and e2fsprogs:

    python3 scripts/ext4-disks.py tests/data/ext4-disks.tar.gz

src/layers/linux/tests.rs says what is on them, so change both together. Linux
6.18 and e2fsprogs 1.47 made the ones that are there.
"""

import contextlib
import os
import shutil
import stat
import struct
import subprocess
import sys
import tempfile

# Version 2 of a file's capabilities, with cap_net_raw.
CAPABILITY = struct.pack("<5I", 0x2000001, 1 << 13, 0, 0, 0)
# Owner, user 1000, group, mask and others.
ACL = struct.pack("<I", 2) + b"".join(
    struct.pack("<HHi", *entry)
    for entry in [(1, 6, -1), (2, 4, 1000), (4, 4, -1), (16, 4, -1), (32, 0, -1)]
)


def run(*command):
    subprocess.run(command, check=True)


def write(path, content=b""):
    with open(path, "wb") as file:
        file.write(content)


@contextlib.contextmanager
def mounted(source, folder, *options):
    os.mkdir(folder)
    run("mount", *options, source, folder)
    try:
        yield folder
    finally:
        run("umount", folder)
        os.rmdir(folder)


@contextlib.contextmanager
def disk(name, *options):
    """Makes a disk, and mounts it. It has the layer of an image."""
    run("mkfs.ext4", "-q", *options, name, "16M")
    with mounted(name, "disk", "-o", "loop"):
        os.mkdir("disk/layer")
        for folder in ("merged", "replaced"):
            os.mkdir(f"disk/layer/{folder}")
        for file in ("deleted", "merged/changed", "merged/socket", "replaced/old"):
            write(f"disk/layer/{file}", b"old")
        yield


def container(name, *options):
    """Mounts the files of a container. Its changes go to disk/<name>/upper."""
    for folder in ("upper", "work"):
        os.makedirs(f"disk/{name}/{folder}")
    folders = f"lowerdir=disk/layer,upperdir=disk/{name}/upper,workdir=disk/{name}/work"
    options = ",".join([folders, *options])
    return mounted("overlay", "files", "-t", "overlay", "-o", options)


def change(files):
    """What a container can do to its files."""
    os.remove(f"{files}/deleted")
    shutil.rmtree(f"{files}/replaced")
    os.mkdir(f"{files}/replaced")
    write(f"{files}/replaced/new", b"new")
    with open(f"{files}/merged/changed", "ab") as file:
        file.write(b" and new")
    os.remove(f"{files}/merged/socket")
    os.mknod(f"{files}/merged/socket", stat.S_IFSOCK | 0o600)
    os.mkdir(f"{files}/new")
    os.mknod(f"{files}/new/socket", stat.S_IFSOCK | 0o600)
    os.setxattr(f"{files}/new", "system.posix_acl_default", ACL)

    os.mknod(f"{files}/block", stat.S_IFBLK | 0o600, os.makedev(259, 700))
    os.mknod(f"{files}/char", stat.S_IFCHR | 0o600, os.makedev(1, 3))
    os.mkfifo(f"{files}/fifo", 0o600)
    os.symlink("target", f"{files}/short")
    os.symlink("t" * 60, f"{files}/long")

    # The inode only has room for the small ones.
    write(f"{files}/attributes")
    os.setxattr(f"{files}/attributes", "security.capability", CAPABILITY)
    os.setxattr(f"{files}/attributes", "system.posix_acl_access", ACL)
    os.setxattr(f"{files}/attributes", "user.large", b"l" * 1000)

    # In more pieces than the inode has room for.
    with open(f"{files}/holes", "wb") as file:
        for index in range(10):
            file.seek(index * 8192)
            file.write(b"%d" % index)

    # Has zeros where the disk still has the text, and room behind its end.
    write(f"{files}/unwritten", b"x" * 20000)
    with open(f"{files}/unwritten") as file:
        os.fsync(file.fileno())
    run("fallocate", "--zero-range", "-o4096", "-l8192", f"{files}/unwritten")
    run("fallocate", "--keep-size", "-o20480", "-l8192", f"{files}/unwritten")

    # Enough names in a folder for an index.
    write(f"{files}/first", b"first")
    os.mkdir(f"{files}/many")
    for index in reversed(range(120)):
        os.link(f"{files}/first", f"{files}/many/{index:060}")


def set_times_and_owners(upper):
    for folder, folders, files in os.walk(upper, topdown=False):
        for name in folders + files:
            path = f"{folder}/{name}"
            os.utime(path, (1_600_000_000, 1_600_000_000), follow_symlinks=False)
    # These need more than 16 bits, and the times more than 32 bits.
    os.chown(f"{upper}/first", 100_000, 200_000)
    os.utime(f"{upper}/first", ns=(0, -1_500_000_000))
    os.utime(f"{upper}/holes", ns=(0, 5_000_000_000_000_000_001))


output = os.path.abspath(sys.argv[1])
with tempfile.TemporaryDirectory() as work:
    os.chdir(work)
    with disk("container.img"):
        with container("container", "redirect_dir=off", "metacopy=off") as files:
            change(files)
        set_times_and_owners("disk/container/upper")
        # A file gets the inode of the folder that mkfs.ext4 made.
        os.rmdir("disk/lost+found")
        write("disk/lost+found", b"found")
        assert os.stat("disk/lost+found").st_ino == 11

    with disk("redirected.img"):
        with container("folder", "redirect_dir=on") as files:
            os.rename(f"{files}/merged", f"{files}/moved")
        with container("file", "metacopy=on") as files:
            os.chmod(f"{files}/merged/changed", 0o600)

    with disk("journal.img"):
        shutil.copyfile("journal.img", "mounted-journal.img")
    with disk("no-journal.img", "-O^has_journal"):
        shutil.copyfile("no-journal.img", "mounted-no-journal.img")

    disks = ["container", "redirected", "mounted-journal", "mounted-no-journal"]
    disks = [f"{name}.img" for name in disks]
    for name in disks:
        run("fallocate", "--dig-holes", name)
    compress = "--use-compress-program=gzip --best"
    run("tar", "--create", "--sparse", compress, f"--file={output}", *disks)
