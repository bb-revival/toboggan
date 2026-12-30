# Fitting SUSFS to a release

SUSFS ships its kernel side as one patch, made for one release of the upstream. On another release some
hunks no longer apply because the lines around them changed. `toboggan susfs` works out where their
lines belong and writes small patches that go on after the published one.

    BKT_SUSFS_DIR=/path/to/susfs4ksu      # a checkout at the branch for this kernel

    toboggan susfs                        # the checked-out branch
    toboggan susfs 5.10.276               # a release merge that toboggan keeps
    toboggan susfs --dry-run              # show it, write nothing, ask nothing

With `BKT_SUSFS_DIR` set, a point release that built says in its report how SUSFS fits it.

## How a place is found

The patch names the version (blob) of every file it was made for. These are in the repository once the
upstream is fetched. SUSFS's change is then merged from that version into the tree's file, as git merges
any change. What git leaves open goes through the rules of a release merge, and one more: where the tree
gained a check that leaves on a failure, the lines of SUSFS go after it, unless they look at the same
variable. The rest is asked on the resolve screen and remembered.

A name that SUSFS uses and the tree lacks is a build error to come. When SUSFS copied the line from the
file, and the tree has another line there, the copy gets the tree's line. Otherwise the name is listed.

The functions that both SUSFS and the tree changed since are listed as well. They are the ones to look at
and to test: a hunk that applies can still meet code that behaves differently.

## What comes out

The patches and a `README.txt` with the reasons go to `<git dir>/benos-kernel-tool/susfs-local/<version>/`,
or to `--out`. The last lines are the settings for the kernel build script:

    SUSFS_LOCAL_DIR=...
    SUSFS_EXPECTED_REJECT="fs/namespace.c.rej fs/stat.c.rej"

The build script has to accept a list in `SUSFS_EXPECTED_REJECT`. `SUSFS_LOCAL_DIR` is given even when the
patch fits as published, so that patches for another release are not applied.

The exit code is 0 when nothing is left to decide. A tree that builds with SUSFS still has to be booted.
