# Teambrew

**Teambrew is a planner for your team.** You keep projects, tasks and
deadlines in one place, everyone sees the same plan, and every change is
written to a history that nobody can quietly edit. It runs as an app on
Windows and Linux, and in any web browser. Your data stays on a computer you
own.

![Teambrew task list](docs/screens-0.2/02-list.png)

By [Dhiva Labs](https://github.com/Dhiva-Labs). Free and open source
(AGPL-3.0). Current version: **0.3.0 pre-release 2**.

**Which part do you need?**

- Using Teambrew on your own computer: [Get the app](#get-the-app).
- Setting up Teambrew for your team (one shared computer that stays on):
  [Set up a team server](#set-up-a-team-server).
- Joining a team that already has a server: install the app, choose
  **Join a team**, and paste the invite link you were sent.

---

## Get the app

All files are on the
[release page](https://github.com/Dhiva-Labs/teambrew/releases/tag/v0.3.0-pre.4).

### Windows

1. Download
   [teambrew-desktop-0.3.0-pre.4-win-x64.zip](https://github.com/Dhiva-Labs/teambrew/releases/download/v0.3.0-pre.4/teambrew-desktop-0.3.0-pre.4-win-x64.zip)
   (about 160 MB).
2. Right-click the file, choose **Extract All**, then open the new folder.
3. Double-click **Teambrew.exe**.
4. Windows may show a blue box, "Windows protected your PC". The app is not
   code-signed yet. Click **More info**, then **Run anyway**.

An installer and a Microsoft Store version are coming.

### Linux (Ubuntu, Debian and similar)

1. Download
   [teambrew-desktop_0.3.0-pre.4_amd64.deb](https://github.com/Dhiva-Labs/teambrew/releases/download/v0.3.0-pre.4/teambrew-desktop_0.3.0-pre.4_amd64.deb)
   (about 110 MB). Your browser saves it in the **Downloads** folder.
2. Open a terminal and paste this. It installs the app:

```bash
sudo apt install ~/Downloads/teambrew-desktop_0.3.0-pre.4_amd64.deb
```

3. Open **Teambrew** from your applications menu.

**Snap Store (also Linux).** Available once the Snap Store finishes its
review:

```bash
sudo snap install teambrew --edge
```

### Mac

There is no Mac app yet. Open your team's server address in a browser
(Safari, Chrome or Firefox). You need a [team server](#set-up-a-team-server).

---

## Set up a team server

A **team server** is one computer that stays switched on and keeps the
team's plan. Everyone else connects to it with the app or a browser.

You do this once. It takes about 15 minutes. Copy each grey box below,
paste it into the terminal (the window where you type commands), and press
**Enter**.

### What you need

- A **Linux computer that stays on**: Ubuntu 22.04, 24.04 or 26.04, or
  Debian 12. An old office PC or a small cloud server is fine. It must be a
  normal 64-bit PC type ("x86_64"), not a Raspberry Pi.
- **Admin rights** on it: you can run commands that start with `sudo`.
- Its **IP address** on your office network. Step 3 shows you how to find it.

You do **not** need to install Rust, Node.js or Docker for this route.

### Step 1: Install two small helper tools

```bash
sudo apt update && sudo apt install -y curl ca-certificates
```

(`curl` downloads files. `ca-certificates` lets it trust GitHub.)

### Step 2: Download the Teambrew server program

```bash
curl -fL -o ~/teambrew https://github.com/Dhiva-Labs/teambrew/releases/download/v0.3.0-pre.4/teambrew-0.3.0-pre.4-x86_64-linux
```

```bash
sudo install -m 0755 ~/teambrew /usr/local/bin/teambrew && rm ~/teambrew
```

Check that it works. It should print `teambrew 0.3.0-pre.4`:

```bash
teambrew --version
```

### Step 3: Find the computer's address

```bash
hostname -I
```

It prints one or more numbers such as `192.168.1.20`. That is the computer's
**IP address**, its address on your office network. Write it down. If it
prints several, use the one that starts with `192.168.`, `10.` or `172.`.

### Step 4: Create the server

First make a separate, locked-down user for the server and a folder for its
data:

```bash
sudo useradd --system --no-create-home --home-dir /var/lib/teambrew --shell /usr/sbin/nologin teambrew
```

```bash
sudo install -d -o teambrew -g teambrew -m 700 /var/lib/teambrew
```

Now create the server's keys and settings:

```bash
sudo -u teambrew teambrew init --lan --data-dir /var/lib/teambrew
```

It prints something like this:

```text
Initialised Teambrew LAN box in /var/lib/teambrew
Public address:      https://192.168.1.20:47300
Team CA fingerprint: ZVL6-3RNO-CO6B-OQEE

ADMIN KEY (shown once, works once, valid until 2026-12-28T06:10:27Z):

  CPWs-vNJEfqS4nOSb9YIHGQPW6ohfmud_oAaqThOUGs

Setup string: paste it into the desktop app (...):

  https://192.168.1.20:47300/setup-server#token=...&ca=...&id=...
```

**Copy this text into a safe place now.**

- The **Public address** is where your team will open Teambrew. The number
  after the last colon (47300) is the **port**.
- The **ADMIN KEY** makes you the owner of the team. It works **once** and
  stops working after **7 days**. Whoever uses it first becomes the owner,
  so do not share it.
- The **Setup string** is the address and the key in one line. You paste it
  in Step 8.
- The **fingerprint** lets you check that you reached the right computer.

Lost it? See [Troubleshooting](#troubleshooting).

If it printed a different port than 47300 (it moves to 47301 and up when
47300 is taken), use that number in Steps 5 and 7.

### Step 5: Open the port in the firewall

A firewall blocks network traffic unless you allow it. Teambrew uses **port
47300**. Run **only the option that matches your computer**.

**Ubuntu with `ufw`.** Check with `sudo ufw status`. If it says "inactive",
skip this step.

```bash
sudo ufw allow from 192.168.0.0/16 to any port 47300 proto tcp
```

This lets computers whose address starts with `192.168.` connect. If your
office network starts with `10.`, use `10.0.0.0/8` instead of
`192.168.0.0/16`. Not sure? Ask whoever looks after your network.

**`firewalld` (Fedora and similar).**

```bash
sudo firewall-cmd --permanent --add-rich-rule='rule family=ipv4 source address=192.168.0.0/16 port port=47300 protocol=tcp accept' && sudo firewall-cmd --reload
```

**No firewall?** Skip this step.

### Step 6: Start it now, and every time the computer starts

This writes a service file (it tells Linux how to run Teambrew). Paste the
whole block at once:

```bash
sudo tee /etc/systemd/system/teambrew-office.service > /dev/null <<'EOF'
[Unit]
Description=Teambrew office server
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=teambrew
Group=teambrew
ExecStart=/usr/local/bin/teambrew serve --data-dir /var/lib/teambrew
Restart=on-failure
RestartSec=3
TimeoutStopSec=20
UMask=0077
NoNewPrivileges=yes
ProtectSystem=strict
ProtectHome=read-only
ReadWritePaths=/var/lib/teambrew
PrivateTmp=yes
PrivateDevices=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectControlGroups=yes
ProtectClock=yes
ProtectHostname=yes
RestrictSUIDSGID=yes
RestrictNamespaces=yes
RestrictRealtime=yes
LockPersonality=yes
RemoveIPC=yes
CapabilityBoundingSet=
AmbientCapabilities=
RestrictAddressFamilies=AF_INET AF_INET6 AF_UNIX AF_NETLINK
SystemCallArchitectures=native
SystemCallFilter=@system-service
SystemCallErrorNumber=EPERM

[Install]
WantedBy=multi-user.target
EOF
```

Then start it:

```bash
sudo systemctl daemon-reload && sudo systemctl enable --now teambrew-office
```

### Step 7: Check that it is running

```bash
systemctl status teambrew-office
```

You should see `active (running)`. Press **q** to leave. Then ask the server
itself (replace `192.168.1.20` with your address from Step 3):

```bash
curl -k https://192.168.1.20:47300/healthz
```

It should answer `{"status":"ok"}`. (`-k` is needed because the server makes
its own security certificate. That is expected.)

Then open `https://192.168.1.20:47300/healthz` from **another** computer on
the office network. If this works on the server but not on the other
computer, the firewall (Step 5) is the cause.

### Step 8: Become the admin

On **your own computer** (not the server):

1. Install the Teambrew app ([Get the app](#get-the-app)) and open it.
2. On the first screen choose **I set up an office server**.
3. Paste the **Setup string** from Step 4.
4. Teambrew checks that it reached the right computer, then asks for your
   name, email and a password, and a name for your workspace. Turn on
   two-factor sign-in when it asks.

You are now the owner. No app handy? Paste the setup string into a web
browser instead. The browser warns that the certificate is not trusted.
That is expected: continue only if the certificate's issuer is "Teambrew team
CA" and its fingerprint matches the one printed in Step 4.

### Step 9: Invite your teammates

In the app, open **Admin**, then **Invites**, and make an invite link for
each person. They install the app, choose **Join a team**, and paste the
link. Or they open the link in a browser.

### Other ways to set up the server

**One command from the source code.** This builds Teambrew on the server
instead of downloading it. It needs `git`, a C compiler, **Rust** and
**Node.js**. The script stops and tells you how to install anything that is
missing, and the first build takes several minutes. It runs as you with no
`sudo` and keeps its data in `~/.local/share/teambrew-server`:

```bash
sudo apt update && sudo apt install -y git build-essential curl
git clone https://github.com/Dhiva-Labs/teambrew
cd teambrew
./scripts/install-server.sh --start
```

`--start` keeps the server running in that window, and closing it stops it.
For always-on, run it again with `--systemd` and follow the commands it
prints. Details: [docs/OFFICE-SERVER.md](docs/OFFICE-SERVER.md).

**Docker.** `docker/compose.lan.yaml` runs the same office server in Docker.
This route has **not been tested yet**. To install Docker, use the
[official instructions](https://docs.docker.com/engine/install/) or its
convenience script:

```bash
curl -fsSL https://get.docker.com | sudo sh
```

Then follow "Docker instead" in [docs/OFFICE-SERVER.md](docs/OFFICE-SERVER.md).

**A server with its own web name** (like `plan.example.com`, with an
automatic certificate from Caddy): see
[docs/INSTALL-server.md](docs/INSTALL-server.md).

---

## Everyday server tasks

Run these on the server. `sudo -u teambrew` runs a command as the server's
own user, so the files keep the right owner.

**Make a new admin key.** Use it if nobody has become the owner yet and the
key is lost or ran out. The old key stops working at once.

```bash
sudo -u teambrew teambrew admin-key --data-dir /var/lib/teambrew
```

**Make a backup now.** The server also backs itself up every night and keeps
the last 14, in `/var/lib/teambrew/backups/`. A copy on the same computer is
not a real backup: copy those files to another computer or a USB drive
regularly. They hold secrets, so keep them private.

```bash
sudo -u teambrew teambrew backup --data-dir /var/lib/teambrew
```

**Restore a backup.** Stop the server, restore (use your file's real name;
it asks you to confirm), then start it again:

```bash
sudo systemctl stop teambrew-office
```

```bash
sudo -u teambrew teambrew restore /var/lib/teambrew/backups/FILE-NAME.tar --data-dir /var/lib/teambrew
```

```bash
sudo systemctl start teambrew-office
```

**Update to a newer version.** Download the new server program as in Step 2
(take the file name of the new version from the
[release page](https://github.com/Dhiva-Labs/teambrew/releases)), then:

```bash
sudo systemctl stop teambrew-office
```

```bash
sudo install -m 0755 ~/teambrew /usr/local/bin/teambrew && rm ~/teambrew
```

```bash
sudo systemctl start teambrew-office
```

The server upgrades its data when it starts, and keeps a safe copy first.

**See the log** (press Ctrl+C to leave):

```bash
journalctl -u teambrew-office -f
```

**Stop it, and keep it from starting at boot:**

```bash
sudo systemctl disable --now teambrew-office
```

**Remove it completely.** This **deletes all your team's data**. Copy the
backups somewhere safe first.

```bash
sudo systemctl disable --now teambrew-office
sudo rm /etc/systemd/system/teambrew-office.service /usr/local/bin/teambrew
sudo rm -r /var/lib/teambrew
sudo userdel teambrew
```

---

## Connect Claude

Teambrew can work with Claude, so you can ask Claude about your plan.

- **The easy way:** in the Teambrew app, open **Settings → Claude** and
  click **Connect Claude**. It sets up Claude Desktop, Claude Code and VS Code
  on this computer, and **Disconnect** undoes it. From a terminal,
  `teambrew connect claude` does the same.
- **Claude Desktop:** download
  [teambrew-0.3.0-pre.4-linux-x86_64.mcpb](https://github.com/Dhiva-Labs/teambrew/releases/download/v0.3.0-pre.4/teambrew-0.3.0-pre.4-linux-x86_64.mcpb)
  and open it in Claude Desktop. It connects to a Teambrew workspace on that
  Linux computer.
- **Claude Code:** see [docs/CLAUDE-PLUGIN.md](docs/CLAUDE-PLUGIN.md).

---

## Troubleshooting

**The app or a browser can't reach the server.**
1. Is it running? On the server run `systemctl status teambrew-office`. If
   not, run `sudo systemctl start teambrew-office`, then read the log:
   `journalctl -u teambrew-office -n 50`.
2. Is the port open? Do [Step 5](#step-5-open-the-port-in-the-firewall)
   again. Your office network may use a different range.
3. Did the address change? Run `hostname -I` on the server. If it differs from
   Step 4, the router gave the computer a new address. In the router's
   settings, look for "DHCP reservation" (or "static lease") and reserve the
   address for this computer, so it never changes again. If it already changed,
   ask for help in a GitHub issue: the server's certificate names the old
   address.

**The browser says the certificate is not trusted.** That is expected:
Teambrew makes its own certificate. Continue only if the issuer is "Teambrew
team CA" and the fingerprint matches the one the server printed. The app does
this check for you.

**I lost the admin key, or it ran out.** On the server, run the `admin-key`
command from [Everyday server tasks](#everyday-server-tasks). It prints a new
key and cancels the old one. Once someone is the owner, they can make a
recovery key in **Admin, then Keys and ownership**.

**The port is already in use.** Teambrew picks the next free one (47301 to
47309) when it creates the server. Read the port in the "Public address" line
printed in Step 4, and use that number in Steps 5 and 7. To choose one
yourself, add `--port 47305` to the `init` command in Step 4.

**The server won't start.** Read the log: `journalctl -u teambrew-office -n
50`. The data folder must be on the computer's own disk, not a network share.

---

## Help inside the app

Press **F1** in the app, or choose **Help** in the sidebar.

## Privacy and security

Your data lives on your own computer or server. Connections use TLS 1.3 with
a post-quantum key exchange, and passwords are stored as hashes. More in
[docs/SECURITY.md](docs/SECURITY.md) and
[docs/SECURITY-PQ.md](docs/SECURITY-PQ.md). Privacy policy:
[docs/PRIVACY-teambrew.md](docs/PRIVACY-teambrew.md).

## Licence

Teambrew is free software under the GNU Affero General Public License,
version 3 only (AGPL-3.0-only): see [LICENSE](LICENSE). The copyright and
attribution terms are in [NOTICE](NOTICE).

## For developers

Building from source, running the tests and how the code is laid out:
[docs/DEVELOPING.md](docs/DEVELOPING.md).

Teambrew was called Crewline until 0.3.0-pre.2.
