# Packaging MAGE Assist

## Local Linux archive

Use this path to test an **unsigned** archive on a native x86_64 or aarch64
Linux host. It does not publish anything.

Start in the repository root with the development shell, Python 3.9 or newer,
GNU tar and coreutils, gzip, cargo-about (tested with 0.9.0) and the locked
dependencies already cached. Supply a **trusted** GNU Linux binary from this
checkout built with default features plus `assist`. It may also include
any combination of `assist-audio`, `assist-ocr` and `assist-webm`. The script
does not build MAGE.

```sh
bash packaging/assist-linux.sh --assist target/release/mage
```

The script executes the staged binary's local `assist --json --diagnostics`.
It checks the reported OS and architecture against the host, checks the version
against Cargo and selects features from `audio_build`, `ocr_build` and
`webm_build` (absent on older binaries without WebM support). It does
not archive the diagnostics or profile state. Check the build log for the source
revision, GNU target and default features: diagnostics cannot verify those or
detect a different provider flavor.

The script runs `cargo tree` and `cargo about generate` offline with `--frozen`,
the native GNU target and the same features. It checks that the external crate
names and versions in `THIRD-PARTY-NOTICES` match the normal and build dependency
tree exactly, and checks the OpenSky credit. `sbom.cdx.json` is a flat CycloneDX
1.5 inventory of that tree, including first-party crates. Sorted components and
no timestamps make the inventory reproducible for the same resolution. It does
not describe system libraries, runtime models or the final linker output.

On 2026-12-20 the extracted x86_64 debug inventory passed strict CycloneDX 1.5
validation with `cyclonedx-python-lib==11.14.0` (768 components). The validator
rejected a copy with an invalid component type. This checks the schema, not
license coverage, binary provenance or a release signature.

The script compares the compressed archive with the staging tree and prints
the SHA-256 checksum of `dist/mage-assist-<arch>-linux.tar.gz`. It refuses to
overwrite an existing archive. Move the previous one aside before another run.
The checksum detects changes; it is not a signature.
The archive includes the desktop entry, icon, Bash completion and [setup
guide](assist.md). It neither enables desktop control nor installs permissions.

For a smoke test, extract the trusted archive into an empty directory:

```sh
dir=$(mktemp -d)
tar -xzf "dist/mage-assist-$(uname -m)-linux.tar.gz" -C "$dir"
cd "$dir/mage-assist-$(uname -m)-linux"
./mage assist --help
./mage assist --json --diagnostics
./mage assist --complete list
bash -n share/bash-completion/completions/mage
```

Before distribution, review cargo-about warnings and the actual license texts.
Offline fallback texts can omit attribution. `about.toml` skips private crates
and the script identifies unpublished workspace packages from Cargo metadata.
The OpenSky fixture notice in `about.hbs`
comes from the revision in [the port plan](opensky-port.md), not a Cargo crate.

The Linux archive is unsigned. Test against a clean target system,
including the desktop portal, permission flows and any enabled audio, OCR and
WebM features.

## Signed native installers

Use a trusted, clean checkout and a native Rust toolchain matching
`rust-toolchain.toml`, Python 3.9 or newer and cargo-about 0.9.0. Cache the
locked dependencies with `cargo fetch --locked` before running the scripts.
Both build `mage` in release mode with defaults and `assist-audio`, using the
native target for the build, notices and CycloneDX inventory. The inventory
checks and limitations above apply here too. Neither installer bundles models,
grants desktop permissions or enables control.

Each script writes the signed installer, its `.sha256` checksum,
`THIRD-PARTY-NOTICES` and `sbom.cdx.json` to `dist/assist-native/`. Move that
directory aside before another run. The installer also carries the notices,
inventory, license, README and docs. Use the native installer for upgrades;
replacing a signed executable with an archive build breaks the signature.

### macOS DMG

On macOS 14 or later with Xcode, provision a Developer ID Application identity
and private key in the signing account's keychain. Store notarization credentials
once with `xcrun notarytool store-credentials mage-assist`. The signing account
must be able to use both entries without an interactive prompt.

```sh
export MAGE_MAC_IDENTITY='Developer ID Application: Your Organization (TEAMID)'
export MAGE_NOTARY_PROFILE=mage-assist
bash packaging/assist-macos.sh
```

The script builds for Apple Silicon or Intel, signs the hardened app with the
audio-input entitlement, signs the DMG, submits it to Apple and staples the
ticket. It checks the signature, ticket and Gatekeeper assessment. Review the
usage descriptions and `PrivacyInfo.xcprivacy` under `packaging/assist-macos/`
against the shipped dependencies and behavior before signing.

### Windows MSIX

Use x64 Windows, PowerShell 7.4 or later, the MSVC toolchain and a Windows SDK
with `makeappx.exe` and `signtool.exe` on `PATH`. Install a trusted code-signing
certificate with access to its private key under `Cert:\CurrentUser\My` for
the signing account. Set the thumbprint without spaces; it selects the
certificate, not the signature algorithm.

```powershell
$env:MAGE_WINDOWS_CERT_SHA1 = 'YOUR_40_HEX_DIGIT_THUMBPRINT'
./packaging/assist-windows.ps1
```

The script takes the publisher from the certificate subject and uses MSIX
version `1.<major>.<minor>.<patch>` for sideloading. Keep the publisher and
package name stable for upgrades. It signs and verifies both `mage.exe` and
the MSIX with SHA-256 and a DigiCert RFC 3161 timestamp. The manifest declares
a full-trust desktop application and microphone access.

### Protected tag workflow

Signing is off by default. Before setting the **repository** Actions variable
`MAGE_SIGN_ASSIST` to `true`:

1. Protect `v*` tags with a ruleset that restricts creation and modification.
   Create the `assist-signing` environment with required reviewers, no
   self-approval and deployments limited to those tags. Review the tagged
   commit, including the workflow and build scripts, before approving.
2. Restrict the `mage-assist-signing` self-hosted runner group to this
   repository's release workflow. Use dedicated, clean hosts labeled
   `mage-macos-arm64` and `mage-windows-x64` with the tools and key stores
   above. Never run pull requests on signing hosts.
3. Set the three identity, profile and thumbprint variables above on the
   environment. Do not upload private keys or notarization credentials.

On a protected `v<major>.<minor>.<patch>` tag matching Cargo, the optional
jobs upload `assist-review-dmg` and `assist-review-msix` workflow artifacts.
The ordinary release job neither waits for signing nor publishes these files.

**Native review is still required.** On clean machines, compare checksums,
install from the downloaded DMG or MSIX and verify the installed signatures.
Launch from Applications or Start, run `assist --json --diagnostics` with the
installed binary, and exercise allow, denial and revocation for microphone,
screen capture and input control where supported. Check upgrade and uninstall,
and review the target-specific notices before distribution.
