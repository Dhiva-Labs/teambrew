'use strict';
// Before 0.3.0-pre.2 the app was called Crewline, and Electron kept its
// profile (team sign-ins, window state) in a folder of that name:
// ~/.config/Crewline on Linux, %APPDATA%\Crewline on Windows. The first
// start under the new name moves that folder to the new one (~/.config/
// Teambrew), before Electron writes anything there. The workspace itself
// is moved by the teambrew program (~/.local/share/crewline -> teambrew).

const fs = require('node:fs');
const path = require('node:path');

const OLD_NAME = 'Crewline';
const NOTE = 'MOVED-TO-TEAMBREW.txt';

function exists(p) {
  try {
    fs.lstatSync(p);
    return true;
  } catch {
    return false;
  }
}

function isDir(p) {
  try {
    return fs.statSync(p).isDirectory();
  } catch {
    return false;
  }
}

/** Is a running Chromium holding this profile? (Linux: its SingletonLock link names host-pid.) */
function profileInUse(dir) {
  let target;
  try {
    target = fs.readlinkSync(path.join(dir, 'SingletonLock'));
  } catch {
    return false;
  }
  const pid = Number(String(target).split('-').pop());
  if (!Number.isInteger(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (e) {
    return e.code === 'EPERM';
  }
}

/**
 * Moves the old profile folder beside `newDir` to `newDir`, once.
 * Returns 'nothing' (the new folder exists, or there is no old one),
 * 'renamed', 'copied' (another disk: the old one stays, with a note), or
 * 'busy' (the old app still runs with it; nothing was moved).
 */
function migrateLegacyProfile(newDir, oldName = OLD_NAME) {
  const oldDir = path.join(path.dirname(newDir), oldName);
  if (path.resolve(oldDir) === path.resolve(newDir)) return 'nothing';
  if (exists(newDir) || !isDir(oldDir)) return 'nothing';
  if (profileInUse(oldDir)) return 'busy';
  try {
    fs.renameSync(oldDir, newDir);
    return 'renamed';
  } catch (e) {
    if (exists(newDir)) throw e;
    if (e.code === 'EBUSY' || e.code === 'EPERM' || e.code === 'EACCES') return 'busy';
    if (e.code !== 'EXDEV') throw e;
  }
  const tmp = path.join(path.dirname(newDir), `.${path.basename(newDir)}.migrating`);
  fs.rmSync(tmp, { recursive: true, force: true });
  fs.cpSync(oldDir, tmp, { recursive: true, preserveTimestamps: true, verbatimSymlinks: true });
  fs.renameSync(tmp, newDir);
  try {
    fs.writeFileSync(
      path.join(oldDir, NOTE),
      `Teambrew (formerly Crewline) copied this folder to\n${newDir}\nand uses that copy now. ` +
        'This folder is no longer used; delete it once you have checked that copy.\n',
    );
  } catch {
    // The note is a courtesy; the copy is what matters.
  }
  return 'copied';
}

module.exports = { migrateLegacyProfile, profileInUse, NOTE };
