# Install Kosh

Use the [latest public release](https://github.com/koshdb/kosh/releases/latest) for the installers and `SHA256SUMS.txt`. Choose the asset for your operating system and CPU. Compare the file digest with the corresponding line in the checksum list before opening it. The release page identifies the version available today. A preview build may include features that are still being tested.

| Platform | Release downloads | Package manager |
| --- | --- | --- |
| macOS | Universal DMG or PKG for Intel and Apple silicon | [Homebrew tap](https://github.com/koshdb/homebrew-tap) with `brew install --cask koshdb/tap/kosh` |
| Windows | MSI or portable ZIP for x86-64 and ARM64, Setup EXE for x86-64 | [Chocolatey](https://community.chocolatey.org/packages/kosh) with `choco install kosh`, or the [Scoop bucket](https://github.com/koshdb/scoop-bucket) with `scoop bucket add koshdb https://github.com/koshdb/scoop-bucket` followed by `scoop install kosh` |
| Debian and Ubuntu | DEB for amd64 or arm64 | Open the local DEB with the system package installer |
| Fedora | RPM for x86-64 or aarch64 | Open the local RPM with the system package installer |
| Other Linux distributions | AppImage or tar archive for x86-64 or aarch64, standalone Flatpak for x86-64 in 0.6.3 | Mark the downloaded AppImage executable before launching it |

AppImageHub [merged the Kosh listing](https://github.com/AppImage/appimage.github.io/pull/13787) after the launch test passed. Use the direct AppImage downloads above if the catalog has not updated. See [Workbench](Workbench.md#linux-rendering) for troubleshooting.

## Other channels

A packaging recipe or a submitted pull request does not guarantee a searchable listing. Use the downloads above until a package has been accepted and verified.

- Follow the [WinGet submission](https://github.com/microsoft/winget-pkgs/pull/508348) for installer validation and contributor agreement status.
- The release includes an MSIX package. Installation depends on signing and trust settings. Microsoft Store publication is a separate submission.
- The previous [Flathub submission](https://github.com/flathub/flathub/pull/11653) closed. The [Flatpak workflow](../../.github/workflows/flatpak-verify.yml) builds and checks the local manifest.
- The repository contains [Arch](../../packaging/linux/arch/), [Snap](../../packaging/linux/snap/snapcraft.yaml) and [Nix](../../flake.nix) recipes. Use the public release for prebuilt downloads.

## Release maintenance

Run the [installer workflow](../../.github/workflows/release.yml) with publication disabled to rehearse a build. It builds for macOS, Windows and Linux on Intel and ARM. Check the artifact manifests, app launch, driver tests, memory results and upgrade paths before publishing. A version tag triggers the publishing workflow.

[Manifest generation](../../scripts/update_registry_manifests.py) uses the release checksums and MSI product codes. The [Homebrew tap](https://github.com/koshdb/homebrew-tap/actions/workflows/stable.yml) and [Scoop bucket](https://github.com/koshdb/scoop-bucket/actions/workflows/stable.yml) each check stable releases every four hours. Both verify the checksums before updating their own repository. Use **Run workflow** on either repository for an immediate check. The release workflow submits the Windows package with `CHOCOLATEY_API_KEY`. Store credentials only in repository secrets. The optional `KOSH_MSIX_IDENTITY_NAME` and `KOSH_MSIX_PUBLISHER` variables configure MSIX identity.
