# VARrecomp

**Windows x64 · English / 한국어 · DMRZ STUDIO**

VARrecomp rewrites Virt-A-Mate (VaM) `.var` packages without the extra layer of ZIP compression. The files inside keep their contents. VaM may spend less time decompressing them, but the package can grow. Loading time depends on the package, storage and cache. There is no guaranteed speedup or FPS gain.

[Download the latest release](https://github.com/DMRZSTUDIO/VARrecomp/releases/latest) · [Change history](CHANGELOG.json) · [Report a problem or request a feature](https://github.com/DMRZSTUDIO/VARrecomp/issues/new/choose)

## First run

Download the **EXE** under **Assets** on the release page, not the source archive. Run `VARrecomp 1.0.0.exe` from a folder of your choice. No installer, Python or VaM plugin is needed. Use **A / 가** to switch languages.

1. Close VaM and any other tools that change the same packages. Start with a few copies in a separate folder.
2. Click **Choose VAR folder…** or drop a folder into the window. Select the folder containing the VARs, usually `AddonPackages`. Subfolders are not scanned.
3. Check the packages and click **Calculate selected**. Compare the sizes and check the disk bar for peak space. Already uncompressed packages are skipped when repacking.
4. Keep **Create backup** and **Preserve modified date** on. The latter keeps the Windows *Date modified* value so repacking need not change VaM’s *New To Old* order. Read-only packages are skipped unless you enable **Auto-clear read-only**.
5. Check your selection. **Repack selected starts immediately.** The app verifies each rebuilt package before replacing the original. Stopping does not undo completed files.

## Backups and disk space

With backups enabled, the first original moves to `VARrecomp Backups/<filename>.var.bak` inside the selected folder. An existing backup is **not** overwritten, even if you later use the same name for a different VAR. Keep an independent copy of anything you cannot replace.

For example, turning a 100 MB package into a 112 MB package requires room for the 112 MB output while the original still exists. Afterward, disk use increases by 112 MB with a new backup, or by 12 MB without a new backup.

To undo a repack, select the **VAR folder**, not the backup folder. Open **Backup / Restore**, check the name and date, then choose **Restore selected…**. Confirming moves the backup back into place, replacing any same-named VAR. It consumes the backup and does not save the outgoing file. Permanent deletion of selected backups is immediate, even for read-only backups, and bypasses the Recycle Bin.

## Updates and local data

Download a new EXE from Releases. If you use a shortcut, place the new EXE in the same folder and run **Settings → Create / update desktop shortcut** in the new version.

Settings, selections, calculation history and diagnostics are stored under `%LOCALAPPDATA%\VARrecomp`. **Settings → Delete local data** clears app records after confirmation, not VARs or backups. Removing the EXE and its shortcut does not undo repacks.

## Troubleshooting

- Tested on Windows 11 with NTFS. The display requires an OpenGL-capable driver. Move operations require a compatible filesystem and the same volume.
- If replacement needs review, inspect the VAR and backup before retrying. After an interrupted move, close VaM and reopen VARrecomp before moving or deleting files yourself.
- For a [GitHub issue](https://github.com/DMRZSTUDIO/VARrecomp/issues/new/choose), use **Copy diagnostics** next to **Recent activity** while the affected folder is still open. Review the report before posting. Never attach packages, backups or raw logs. Remove personal paths and filenames from any examples. Nothing is submitted automatically.

## Build from source

Use Windows x64 with Rust installed via rustup (MSVC host), Visual Studio Build Tools with **Desktop development with C++** and a Windows SDK. Run these commands in the repository root. The first build needs network access for the pinned toolchain and dependencies.

```powershell
cargo build --release --locked
cargo test --locked
```

The output is `target\release\varrecomp.exe` with the MSVC runtime linked statically. Icons, help, translations and third-party notices are embedded. The optional, ignored comparison against a legacy Python implementation is not part of the public build or default test run.

## Credits and terms

DMRZ STUDIO designed and directed VARrecomp. OpenAI Codex generated most of the code.

The [DMRZ Source-Available License 1.0](LICENSE) ([한국어](LICENSE.ko.md)) allows private changes, use as a tool to create paid content, and free sharing of the unmodified official EXE or complete source. This is a source-available project, not open source.

Do not sell or rent the program or code, charge for access, include it in a paid bundle or incorporate it into a commercial product or service. Donations must be optional and must not affect access, features or update timing.

### Translations, forks and contributions

You may publish a translation, a modified build or a derivative of another fork **for free without prior approval**. No fork is needed for private changes or for sharing the unchanged official release. To distribute a derivative publicly:

1. **Use a public GitHub fork** of [VARrecomp](https://github.com/DMRZSTUDIO/VARrecomp) or of another fork in its network. Keep links to the original project and your immediate source. Identify the maintainer, base version and changes. Preserve the full license, credits and third-party notices. Apply the same terms to your changes.
2. Publish the complete matching source, build files and instructions in that fork for free. Keep them available while distributing the version. You can share executables outside GitHub. Include the fork link and exact source revision with every download. A link to the commit in the fork identifies both.
3. Mark the repository, downloads and app as unofficial. Distinguish the publisher, support and update links from DMRZ STUDIO's. An example title is **VARrecomp 1.0.0 — Unofficial Chinese translation**. We recommend separate settings folders and shortcut names to avoid conflicts with the official app.

If you reshare an unchanged derivative, keep its existing fork link, source revision and notices. You do not need to create another fork.

Contributors keep their rights. Only submit or distribute work you have permission to contribute. Everyone may build on released changes under the same terms. DMRZ STUDIO may select and adapt contributions for a free official release with attribution and source, without additional approval or payment. Submitting a pull request to the official project is optional.

Keep the supplied artwork within VARrecomp; do not reuse it separately or imply endorsement. Third-party components and fonts retain their own licenses. Their notices are available offline in **Help → About** and in [the bundled archive](assets/third-party-notices.zip). Separate benchmark VAR packages follow their own terms.
