# Installing the M0 dev build (Ubuntu)

This is a pre-release build. Its data carries into later builds through the
normal upgrades.

```bash
sudo apt install ./teambrew-desktop_0.0.1-m0-dev_amd64.deb
```

Then open **Teambrew** from the app menu, or run `teambrew-desktop`.

- The first launch asks for your name and a workspace name. There is no
  account: the workspace is kept on this computer only.
- Data: `~/.local/share/teambrew` (readable only by you). Backups go to
  `backups/` inside it when you run `teambrew backup`.
- `teambrew doctor` checks the install.
- Remove: `sudo apt remove teambrew-desktop` (your data folder stays).
