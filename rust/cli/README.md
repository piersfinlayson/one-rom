# One ROM CLI

This directory contains the source code and build scripts for the One ROM command-line interface (CLI) tool.

The CLI is a Rust application that provides a cross-platform CLI to manage One ROMs, including those with the USB plugin to provide management of One ROM while running (serving bytes).

For instructions on using the CLI, see [The CLI manual](/docs/CLI-MANUAL.md).

## Building

With the One ROM [build environment](/INSTALL.md) installed, from this directory:

```bash
cargo build --release
```

To build the Windows artifacts you need a Windows build machine — see
[Setting up a Windows build machine](/docs/SETUP-WINDOWS-BUILD-MACHINE.md).

## Releasing

The CLI has two release channels:

- **The `onerom` binary** — cross-platform CLI artifacts distributed via
  https://onerom.org/cli and tagged `cli-vX.Y.Z`. Steps below.
- **The `onerom` crate** — published to crates.io with the main One ROM release
  (see [RELEASE.md](/RELEASE.md)).

### Binary release

1. Check whether [the CLI manual](/docs/CLI-MANUAL.md) needs updating for this
    release, including its "as of release vX.Y.Z" banner.  The manual's PDF also
    contains [the overview](/docs/OVERVIEW.md), so check that too.  Do this
    first — step 7 renders the manual to PDF, so any correction has to be in
    before then.

2. Build the release artifacts for all platforms:

    ```bash
    scripts/build-release.sh pin=WIN_SIGNING_PIN
    ```

    Artifacts are placed in the `dist/` directory.

3. Tag the current commit in `one-rom` and push.  Tags are signed, so they
    take a message:

    ```bash
    git tag -s -a cli-vX.Y.Z -m "CLI vX.Y.Z"
    git push origin cli-vX.Y.Z
    ```

4. Copy a fine-grained GitHub token for `one-rom`, with Contents set to "Read and write", and log in with it:

    ```bash
    pbpaste | gh auth login -h github.com --with-token
    ```

5. Upload the artifacts to the `cli-vX.Y.Z` GitHub release, with this version's section of [CHANGELOG.md](CHANGELOG.md) as its notes, and update the CLI release manifest in the One ROM images repo.  Assuming ../../../one-rom-images exists:

    ```bash
    scripts/release.py --input-dir dist --output-dir ../../../one-rom-images
    ```

6. Log out of GitHub:

    ```bash
    gh auth logout
    ```

7. Build and stage the CLI manual PDF, so the manual is published with the
    binary it documents.  From the repository root:

    ```bash
    ci/build-docs.sh ../one-rom-images --source cli
    ```

    `--source cli` selects the documents on the CLI's release cycle, which is
    the manual alone — the chip references move with the firmware and are
    published by its release instead.  The toolchain is installed once with
    `ci/install-doc-tools.sh`, which prints a directory to put on `PATH`.

    The manual is staged at
    `one-rom-images/docs/cli-manual/vX.Y.Z/` and merged into that document's
    `releases.json`.  The script does not set `latest` - review the diff and set
    it there.

8. Commit the changes to the one-rom-images repo and push:
    ```bash
    cd ../../../one-rom-images
    git add .
    git commit -m "Update One ROM CLI releases"
    git push
    ```

9. Check new releases appear at https://onerom.org/cli/