# Teambrew on Windows (desktop app)

Windows gets the **desktop app only**, for admins and team members. The team
server stays on Linux (docs/INSTALL-server.md). Mac users open the server's
address in a browser.

The app bundles its own `teambrew.exe`, which keeps the "on this computer"
workspace and runs the "Join a team" windows. Nothing else is installed.

**Status: pre-release, not yet run on Windows.** Everything here was
cross-built on Linux. The checklist in "Test on Windows" is the first real
run. Report what fails, with the text of any error box.

## 1. What is shipped

| File | What it is |
| --- | --- |
| `teambrew-desktop-<version>-win-x64-setup.exe` | NSIS installer. Per user, no administrator rights; Start menu and desktop shortcuts. Built on Windows (section 5). |
| `teambrew-desktop-<version>-win-x64.zip` | Portable copy: unzip anywhere, run `Teambrew.exe`. |
| `teambrew-desktop-<version>-win-x64.appx` | Microsoft Store package, built on Windows (section 5). |

Nothing is code-signed. Windows SmartScreen therefore shows "Windows
protected your PC" for the installer and the zip's `Teambrew.exe`. Choose
**More info → Run anyway**. The Store package has no warning, because the
Store signs it.

## 2. Install

**Installer:** run `teambrew-desktop-<version>-win-x64-setup.exe`. It goes to
`%LOCALAPPDATA%\Programs\Teambrew` by default.

**Portable:** unzip into a folder you own, such as `C:\Users\<you>\Apps\Teambrew`.
Then run `Teambrew.exe`. Don't unzip into a OneDrive-synced folder.

**Store:** search for **Teambrew** in the Microsoft Store, once it is
published there (section 5).

Where things live:

- Workspace (the database, `backups\`, `snapshots\`, LAN and offline-copy
  folders): `%LOCALAPPDATA%\Teambrew`. That folder inherits your user
  profile's permissions, so only you, SYSTEM and Administrators can read it.
  The Store package redirects it into the package's own folder, under
  `%LOCALAPPDATA%\Packages\<package>\LocalCache\Local\Teambrew` (this
  redirection is not verified yet).
- The window's own settings and sign-ins for team windows:
  `%APPDATA%\Teambrew`.
- Uninstalling (Settings → Apps → Teambrew) leaves `%LOCALAPPDATA%\Teambrew`
  in place. Delete that folder yourself to remove the workspace.

## 3. Use it with the office server

1. **Trust the server's certificate (once per computer).** This step is
   needed when the server runs on a bare IP with Caddy's internal CA
   (docs/INSTALL-server.md, "HTTPS with no domain"). Get `root.crt` from
   whoever runs the server. Double-click it, choose **Install Certificate →
   Current User → Place all certificates in the following store →
   Trusted Root Certification Authorities**, then confirm. Skip this step
   when the server has a real domain with a public certificate.
2. Open Teambrew. On "How will you use Teambrew?", choose **My team, through
   a server → Join a team server**. You can also use **Join a team** in
   Settings later.
3. Enter the address the server admin gave you, such as
   `https://192.168.1.20`. It must start with `https://`.
4. A team window opens with the server's own sign-in. Sign in with the
   account or invite the admin made for you. Admins sign in with their admin
   account and two-factor code, and the admin pages open in the same window.

Sharing a workspace **from** a Windows computer ("My team, on our network →
Share from this computer") is not available on Windows yet. Network
detection there is not built (plan, L1 spike 17), so the app refuses with a
message and fails closed. Joining a team that is shared from a Linux
desktop works, with its pinned certificate.

## 4. Limits on Windows (known)

- **File permissions.** On Linux every file is chmod 600 or 700. Windows has
  no modes. The default folder is private through the profile's ACL. A
  custom `--data-dir` gets whatever permissions its parent folder has, so
  keep it inside your profile. `teambrew doctor` reports permissions as
  "not checked on this system".
- **Free-space check** is skipped. **Network-drive detection** is not done
  either: don't put the workspace on a mapped drive or a `\\server\share`
  path, because SQLite's WAL mode breaks there.
- **System keyring** for device tokens (offline copies) has no Windows store
  yet. The app offers the two "no keyring" choices instead.
- **Server mode** (`teambrew serve` without `--desktop`) is not supported on
  Windows. Run the server on Linux.

## 5. Build on Windows (Store package, and a native check)

The Linux cross-build (section 6) makes the zip. The NSIS installer and the
Store `.appx` are built on a Windows machine. Run these steps in
**PowerShell**, as your normal user.

### 5a. Quick route: only Node.js, reusing the cross-built teambrew.exe

This route makes the installer and checks `teambrew.exe` with no compiler
on Windows. Copy `teambrew.exe` from the Linux build
(`target/x86_64-pc-windows-gnullvm/release/teambrew.exe`) to the Windows
machine first, for example to `$HOME\Downloads\teambrew.exe`.

```powershell
winget install --id Git.Git -e
winget install --id OpenJS.NodeJS.LTS -e
# open a new PowerShell window, then:
git clone https://github.com/Dhiva-Labs/crewline.git
cd crewline
git checkout feat/windows-build        # or main, once merged
New-Item -ItemType Directory -Force desktop\resources | Out-Null
Copy-Item $HOME\Downloads\teambrew.exe desktop\resources\teambrew.exe
.\desktop\resources\teambrew.exe --version
.\desktop\resources\teambrew.exe doctor
cd desktop
npm ci --no-audit --no-fund
npm test
npm run dist:win     # desktop\dist\…-win-x64.zip and …-win-x64-setup.exe
```

For the Store package, add the Windows SDK
(`winget install --id Microsoft.WindowsSDK.10.0.26100 -e`) and continue with
section 5c.

### 5b. Full native build (MSVC)

Install the tools once. Each of them shows its own license; accept it
yourself:

```powershell
winget install --id Git.Git -e
winget install --id OpenJS.NodeJS.LTS -e
winget install --id Rustlang.Rustup -e
# Windows SDK (makeappx, signtool): the "Windows 11 SDK" from
#   https://developer.microsoft.com/windows/downloads/windows-sdk/
# or: winget install --id Microsoft.WindowsSDK.10.0.26100 -e
# Rust's MSVC target also needs "Visual Studio Build Tools" with the
# "Desktop development with C++" workload:
winget install --id Microsoft.VisualStudio.2022.BuildTools -e --override "--quiet --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
```

Open a new PowerShell window, then build:

```powershell
git clone https://github.com/Dhiva-Labs/crewline.git
cd crewline
git checkout feat/windows-build        # or main, once merged
rustup default stable
# The UI
npm --prefix ui ci --no-audit --no-fund
npm --prefix ui run build
# teambrew.exe, natively with MSVC
cargo build --release --locked -p teambrew
New-Item -ItemType Directory -Force desktop\resources | Out-Null
Copy-Item target\release\teambrew.exe desktop\resources\teambrew.exe
.\desktop\resources\teambrew.exe --version
.\desktop\resources\teambrew.exe doctor
# Tests that run on Windows (some are Unix-only and won't compile yet;
# note which ones fail)
cargo test -p teambrew-core --lib
# The desktop packages
cd desktop
npm ci --no-audit --no-fund
npm test
npm run dist:win     # zip + NSIS installer in desktop\dist
```

### 5c. Store package

Do these steps once, in
[Partner Center](https://partner.microsoft.com/dashboard):

1. Register as an app developer, as an individual or a company. Microsoft
   shows the terms and any fee, and you accept them yourself.
2. **Apps and games → New product → MSIX or PWA app**, and reserve the name
   **Teambrew**.
3. Open **Product management → Product identity**. Copy
   `Package/Identity/Name`, `Package/Identity/Publisher` (`CN=…`) and
   `Package/Properties/PublisherDisplayName` into the `appx:` section of
   `packaging/electron-builder.yml`. They replace the three `REPLACE_WITH_…`
   values.

The Store tiles (`StoreLogo`, `Square44x44Logo`, `Square150x150Logo`,
`Wide310x150Logo`) are in `desktop/build/appx/`, made from
`packaging/icons/512x512.png`. Then build, still in `desktop\`:

```powershell
npm run dist:appx    # desktop\dist\teambrew-desktop-<version>-win-x64.appx
```

The package is unsigned on purpose: the Store signs it after upload. To try
it locally before uploading, make a self-signed certificate whose subject
equals the `publisher` value, sign with `signtool`, and install it. Or turn
on Developer Mode and run `Add-AppxPackage -Register` on the unpacked
folder. For local tests only:

```powershell
$pub = "CN=REPLACE_WITH_PUBLISHER_ID"   # the same value as in the yml
$cert = New-SelfSignedCertificate -Type Custom -Subject $pub -KeyUsage DigitalSignature `
  -FriendlyName "Teambrew test" -CertStoreLocation Cert:\CurrentUser\My `
  -TextExtension @("2.5.29.37={text}1.3.6.1.5.5.7.3.3", "2.5.29.19={text}")
# Trust it (Local Machine > Trusted People needs an admin PowerShell), then:
& "C:\Program Files (x86)\Windows Kits\10\bin\10.0.26100.0\x64\signtool.exe" sign /fd SHA256 /sha1 $cert.Thumbprint dist\teambrew-desktop-*-win-x64.appx
Add-AppxPackage dist\teambrew-desktop-*-win-x64.appx
```

Submit: in Partner Center, **Submissions → Start submission**. Fill in
Pricing (free), Properties (category **Productivity**), Age ratings and
Store listing, using the description from the Linux listing. Under
**Packages**, upload the `.appx`. The package declares
`runFullTrust` (all Electron apps do), so explain it under **Submission
options → Restricted capabilities**: "Teambrew is an Electron desktop app.
It runs its bundled teambrew.exe for the local workspace." Then submit for
certification.

## 6. Cross-build on Linux (what CI and the owner's laptop use)

```bash
# once: llvm-mingw under ~/.local/opt (top of scripts/build-windows.sh)
scripts/build-windows.sh --package
```

It builds `target/x86_64-pc-windows-gnullvm/release/teambrew.exe` with the
C runtime linked statically, checks that it imports only Windows' own DLLs,
copies it to `desktop/resources/teambrew.exe`, then packages the desktop
app. Without wine it makes only the zip. electron-builder runs the NSIS
uninstaller stub under wine, so the installer is built on Windows
(`npm run dist:win`, section 5) or on a Linux machine that has wine. The
`.appx` always needs Windows. The script also checks that the packaged
`Teambrew.exe` carries the `ELECTRONASAR` integrity resource; without it,
the integrity fuse would stop the app from starting.

## 7. Test on Windows (first run checklist)

1. Run the installer: SmartScreen → More info → Run anyway; it installs
   without an admin prompt.
2. Start Teambrew from the Start menu. Expected: no console window, the
   "How will you use Teambrew?" screen.
3. Choose **Just me, on this computer**, make a workspace, add a project and
   two tasks. Close and reopen the app: the work is still there. Check that
   `%LOCALAPPDATA%\Teambrew\crewline.db` exists.
4. Start a second copy from the Start menu: the first window comes to the
   front instead (single-instance lock).
5. In PowerShell, run
   `& "$env:LOCALAPPDATA\Programs\Teambrew\resources\teambrew.exe" doctor`.
   It works with the app open. Expected: every line OK or "not checked on
   this system".
6. Join the office server as in section 3: certificate, address
   `https://<server IP>`, sign in with the admin account. Check that the
   admin pages open, and that you can invite a teammate and change a
   member's role.
7. Close the app while a team window is open. Reopen it: the team is still
   listed, and its window signs you back in.
8. Uninstall from Settings → Apps. `%LOCALAPPDATA%\Teambrew` stays.
