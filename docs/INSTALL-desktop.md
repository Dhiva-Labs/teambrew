# Installing the M0 dev build (Ubuntu)

This is a pre-release build. Its data carries into later builds through the
normal upgrades.

```bash
sudo apt install ./crewline-desktop_0.0.1-m0-dev_amd64.deb
```

Then open **Crewline** from the app menu, or run `crewline-desktop`.

- The first launch asks for your name and a workspace name. There is no
  account: the workspace is kept on this computer only.
- Data: `~/.local/share/crewline` (readable only by you). Backups go to
  `backups/` inside it when you run `crewline backup`.
- `crewline doctor` checks the install.
- Remove: `sudo apt remove crewline-desktop` (your data folder stays).
