# Code signing policy

Free code signing is intended to be provided by [SignPath.io](https://signpath.io/), using a free open-source certificate from the [SignPath Foundation](https://signpath.org/).

## Project roles

- **Committers and reviewers.** Maintainers with write access to the public Shear repository.
- **Approvers.** Maintainers authorized in SignPath to approve release signing requests after reviewing the GitHub Actions workflow run and commit SHA.

## Build and signing provenance

Signed release artifacts are produced exclusively by automated GitHub Actions workflows triggered from immutable version tags in the public Shear repository. No developer workstation private keys exist, and no locally compiled binaries or locally compiled media DLLs are submitted for signing.

Signed Windows artifacts include:

- `shear.exe`
- `shear_shell_ext.dll`
- Reproducibly built LGPL media DLLs (`avutil-61.dll`, `avcodec-63.dll`, `avformat-63.dll`, `avfilter-12.dll`, `swscale-10.dll`, `swresample-7.dll`, `libmpv-2.dll`) after passing the automated `shear-lgpl-verify` gate
- The Windows installer (`Shear-Setup-x64.exe`) and Windows 11 Explorer Sparse Package (`Shear-Shell.msix`; distributed only once code signing is enabled in the release workflow, because Windows AppX registration rejects unsigned packages)

## Privacy policy

Shear has no telemetry and no analytics, and it edits your media files entirely on your computer.

Shear uses the network for one thing: asking GitHub whether a newer version of Shear has been released. It does this only:

- when you click **Check for updates** in Settings, or
- after Shear starts, at most once a day, if you turn on **Check automatically** in Settings. This is off by default.

The request goes to GitHub's public API over HTTPS. It contains no identifiers and nothing about you, your computer, or your files. As with any web request, GitHub can see your IP address, which is covered by the [GitHub Privacy Statement](https://docs.github.com/en/site-policy/privacy-policies/github-general-privacy-statement).

Shear does not download or install updates. If a newer version exists, it tells you and can open the release page in your browser.
