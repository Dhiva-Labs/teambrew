#!/usr/bin/env bash
# Cross-builds teambrew.exe (x86_64 Windows) on Linux, copies it where the
# desktop package expects it, and with --package also builds the Windows
# desktop zip, plus the NSIS installer when wine is installed (electron-
# builder runs the uninstaller stub under wine). docs/INSTALL-windows.md.
#
# The C parts (bundled SQLite, ring) are compiled with llvm-mingw, a
# user-space MinGW-w64 toolchain built on LLVM (Apache-2.0 with LLVM
# exceptions, ISC and others; its LICENSE.TXT). No administrator rights, no
# Microsoft SDK and no license to accept. It needs the Rust target
# x86_64-pc-windows-gnullvm: llvm-mingw has no libgcc, so the -gnu target
# does not link with it.
#
#   scripts/build-windows.sh              teambrew.exe only
#   scripts/build-windows.sh --package    and desktop/dist/*-win-x64.zip
#                                         (and *-setup.exe with wine)
#
# Environment:
#   LLVM_MINGW=<dir>   the extracted llvm-mingw (default: the newest
#                      ~/.local/opt/llvm-mingw-*-ucrt-ubuntu-*-x86_64)
#   SKIP_UI=1          reuse ui/dist as it is
#   CARGO_BUILD_JOBS   passed through to cargo
#
# Getting llvm-mingw (once, ~85 MB), from its official releases page
# https://github.com/mstorsjo/llvm-mingw/releases :
#   mkdir -p ~/.local/opt && cd ~/.local/opt
#   curl -LO https://github.com/mstorsjo/llvm-mingw/releases/download/20261215/llvm-mingw-20261215-ucrt-ubuntu-22.04-x86_64.tar.xz
#   sha256sum llvm-mingw-20261215-ucrt-ubuntu-22.04-x86_64.tar.xz
#   # 7f4e94c4c3a22644d55d161c15c3c0cb4aae2373a83af87e460bb8c0af7058be
#   tar -xf llvm-mingw-20261215-ucrt-ubuntu-22.04-x86_64.tar.xz
set -euo pipefail
cd "$(dirname "$0")/.."

package=0
for a in "$@"; do
  case "$a" in
    --package) package=1 ;;
    *) echo "unknown argument: $a"; exit 2 ;;
  esac
done

target=x86_64-pc-windows-gnullvm
var=${target//-/_}
VAR=${var^^}

if [ -z "${LLVM_MINGW:-}" ]; then
  LLVM_MINGW=$(ls -d "$HOME"/.local/opt/llvm-mingw-*-ucrt-ubuntu-*-x86_64 2>/dev/null | sort | tail -1 || true)
fi
if [ -z "${LLVM_MINGW:-}" ] || [ ! -x "$LLVM_MINGW/bin/x86_64-w64-mingw32-clang" ]; then
  echo "llvm-mingw not found. Extract it under ~/.local/opt or set LLVM_MINGW (see the top of this script)."
  exit 1
fi
echo "Using llvm-mingw at $LLVM_MINGW"
export PATH="$LLVM_MINGW/bin:$PATH"
export "CC_${var}=x86_64-w64-mingw32-clang"
export "CXX_${var}=x86_64-w64-mingw32-clang++"
export "AR_${var}=llvm-ar"
export "CARGO_TARGET_${VAR}_LINKER=x86_64-w64-mingw32-clang"
# Link the C runtime pieces (libunwind, libc++) statically: the .exe must
# start on a clean Windows with only system DLLs.
export "CARGO_TARGET_${VAR}_RUSTFLAGS=-C target-feature=+crt-static"

rustup target list --installed | grep -qx "$target" || rustup target add "$target"

if [ "${SKIP_UI:-0}" != 1 ]; then
  # Install the UI's packages only when they are missing: in a git worktree
  # ui/node_modules may be a link into the main checkout, which `npm ci`
  # would wipe.
  if [ ! -e ui/node_modules ]; then
    npm --prefix ui ci --no-audit --no-fund
  fi
  npm --prefix ui run build
fi
# The old CREWLINE_ names of these variables still work.
for v in GOOGLE_CLIENT_ID GOOGLE_CLIENT_SECRET GOOGLE_CLIENT_JSON; do
  old="CREWLINE_$v" new="TEAMBREW_$v"
  if [ -z "${!new:-}" ] && [ -n "${!old:-}" ]; then export "$new=${!old}"; fi
done
if [ -n "${TEAMBREW_GOOGLE_CLIENT_ID:-}" ]; then
  echo "Embedding the Google client from the environment."
fi

cargo build --release --locked --target "$target" -p teambrew
exe="target/${target}/release/teambrew.exe"
file "$exe" | grep -q "PE32+ executable.*x86-64" || { echo "not a Windows x64 program: $(file "$exe")"; exit 1; }

# Only Windows' own DLLs may be imported.
bad=$(llvm-objdump -p "$exe" | awk '/DLL Name:/ {print tolower($3)}' |
  grep -Ev '^(kernel32|advapi32|ntdll|ws2_32|bcrypt|bcryptprimitives|userenv|secur32|crypt32|iphlpapi|ole32|oleaut32|shell32|user32|synchronization|api-ms-win-.*)\.dll$' || true)
if [ -n "$bad" ]; then
  echo "teambrew.exe imports non-system DLLs: $bad"
  exit 1
fi

mkdir -p desktop/resources
cp "$exe" desktop/resources/teambrew.exe
if [ -n "${TEAMBREW_GOOGLE_CLIENT_JSON:-}" ]; then
  grep -q '"installed"' "$TEAMBREW_GOOGLE_CLIENT_JSON" || { echo "TEAMBREW_GOOGLE_CLIENT_JSON is not a Desktop app client file"; exit 1; }
  install -m 0644 "$TEAMBREW_GOOGLE_CLIENT_JSON" desktop/resources/google-client.json
  echo "Copied the Google client file to desktop/resources/google-client.json"
else
  rm -f desktop/resources/google-client.json
fi
echo "Built $exe ($(du -h "$exe" | cut -f1)), copied to desktop/resources/teambrew.exe"
sha256sum "$exe"

if [ "$package" = 1 ]; then
  [ -d desktop/node_modules ] || npm --prefix desktop ci --no-audit --no-fund
  if command -v wine >/dev/null 2>&1; then
    npm --prefix desktop run dist:win
  else
    echo "No wine here: building the zip only. Build the installer on Windows (npm run dist:win)."
    npm --prefix desktop run dist:win-zip
  fi
  # The packaged Teambrew.exe must carry the asar integrity resource, or the
  # integrity fuse stops it from starting on Windows.
  resources=$(llvm-readobj --coff-resources desktop/dist/win-unpacked/Teambrew.exe)
  grep -q ELECTRONASAR <<<"$resources" || { echo "Teambrew.exe has no ELECTRONASAR integrity resource"; exit 1; }
  ls -l desktop/dist/*win*.zip desktop/dist/*setup.exe 2>/dev/null || true
  (cd desktop/dist && sha256sum ./*win*.zip ./*win*setup.exe 2>/dev/null) || true
fi
