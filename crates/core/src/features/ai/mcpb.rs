//! Claude Desktop extension (`.mcpb`) manifest and bundle builder.
//!
//! Builds a binary-type MCPB ZIP archive around the `teambrew` executable
//! (`server/teambrew`), `icon.png`, and `manifest.json`. The bundle NEVER
//! embeds any API token: `user_config.teambrew_token` is marked `sensitive`
//! so Claude Desktop keeps it in the OS keychain and passes it as
//! `TEAMBREW_TOKEN` when starting `teambrew mcp`.

use std::path::Path;

use serde_json::{Value, json};

use super::tools;
use crate::error::{Error, Result};
use crate::ops::upgrade::VERSION;

/// Bundle icon (128x128 PNG from `packaging/icons/`).
const ICON_PNG: &[u8] = include_bytes!("../../../../../packaging/icons/128x128.png");

/// Generates the MCPB `manifest.json` (`manifest_version: "0.3"`), with tool
/// names and descriptions from `features/ai/tools.rs`. This is the one
/// manifest: the app's download and `scripts/build-mcpb.sh` (through
/// `teambrew mcpb-manifest`) both use it.
///
/// A tool entry holds only `name` and `description`, as the MCPB schema
/// allows. The read-only and destructive hints reach Claude at runtime in
/// `tools/list`.
pub fn manifest_json(default_data_dir: Option<&str>) -> Value {
    let data_dir = default_data_dir.unwrap_or("${HOME}/.local/share/teambrew");
    let tool_entries: Vec<Value> = tools::definitions()
        .into_iter()
        .map(|d| {
            json!({
                "name": d.name,
                "description": d.description,
            })
        })
        .collect();
    json!({
        "manifest_version": "0.3",
        "name": "teambrew",
        "display_name": "Teambrew",
        "version": VERSION,
        "description": "Connect Claude Desktop to your local Teambrew project plan over stdio.",
        "long_description": "Read and update projects, tasks, timelines, workload, comments, and history in your local Teambrew workspace. Every change is logged with an AI badge and can be undone from History.",
        "author": {
            "name": "Dhiva Labs",
            "url": "https://github.com/Dhiva-Labs/crewline"
        },
        "repository": {
            "type": "git",
            "url": "https://github.com/Dhiva-Labs/crewline"
        },
        "license": "AGPL-3.0-only",
        "icon": "icon.png",
        "server": {
            "type": "binary",
            "entry_point": "server/teambrew",
            "mcp_config": {
                "command": "${__dirname}/server/teambrew",
                "args": ["mcp", "--data-dir", "${user_config.data_dir}"],
                "env": {
                    "TEAMBREW_TOKEN": "${user_config.teambrew_token}"
                }
            }
        },
        "tools": tool_entries,
        "tools_generated": false,
        "user_config": {
            "teambrew_token": {
                "type": "string",
                "title": "Teambrew API token",
                "description": "A stdio token from Teambrew (Settings -> Connect Claude). Stored in your OS keychain and passed to teambrew mcp as TEAMBREW_TOKEN.",
                "sensitive": true,
                "required": true
            },
            "data_dir": {
                "type": "directory",
                "title": "Teambrew data folder",
                "description": "Folder where Teambrew stores your local workspace.",
                "default": data_dir,
                "required": true
            }
        },
        "compatibility": {
            "platforms": ["linux"]
        },
        "keywords": ["project-management", "tasks", "planning", "timeline", "teambrew"]
    })
}

/// Builds a `.mcpb` ZIP archive wrapping `binary_path` with `manifest.json`
/// and `icon.png`. No token or secret is ever written into the archive.
pub fn build_bundle(binary_path: &Path, default_data_dir: Option<&str>) -> Result<Vec<u8>> {
    let binary = std::fs::read(binary_path)
        .map_err(|e| Error::Refused(format!("Could not read the Teambrew executable for the extension: {e}")))?;
    let manifest = serde_json::to_vec_pretty(&manifest_json(default_data_dir))?;
    Ok(zip_store(&[
        ("manifest.json", &manifest, 0o100644),
        ("icon.png", ICON_PNG, 0o100644),
        ("server/teambrew", &binary, 0o100755),
    ]))
}

/// Minimal standard ZIP writer (method 0 / STORE) with Unix file permissions
/// so `server/teambrew` unpacks executable (`0755`).
fn zip_store(entries: &[(&str, &[u8], u32)]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data, unix_mode) in entries {
        let name_b = name.as_bytes();
        let crc = crc32(data);
        let size = data.len() as u32;
        let offset = out.len() as u32;

        // Local file header
        out.extend_from_slice(&0x0403_4b50u32.to_le_bytes());
        out.extend_from_slice(&20u16.to_le_bytes()); // version needed: 2.0
        out.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 filename flag
        out.extend_from_slice(&0u16.to_le_bytes()); // compression: STORE
        out.extend_from_slice(&0u16.to_le_bytes()); // mod time
        out.extend_from_slice(&0x5421u16.to_le_bytes()); // mod date (2022-01-01)
        out.extend_from_slice(&crc.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        out.extend_from_slice(&0u16.to_le_bytes()); // extra len
        out.extend_from_slice(name_b);
        out.extend_from_slice(data);

        // Central directory header
        central.extend_from_slice(&0x0201_4b50u32.to_le_bytes());
        central.extend_from_slice(&0x031Eu16.to_le_bytes()); // version made by: Unix 3.0
        central.extend_from_slice(&20u16.to_le_bytes()); // version needed: 2.0
        central.extend_from_slice(&0x0800u16.to_le_bytes()); // UTF-8 flag
        central.extend_from_slice(&0u16.to_le_bytes()); // compression: STORE
        central.extend_from_slice(&0u16.to_le_bytes());
        central.extend_from_slice(&0x5421u16.to_le_bytes());
        central.extend_from_slice(&crc.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&size.to_le_bytes());
        central.extend_from_slice(&(name_b.len() as u16).to_le_bytes());
        central.extend_from_slice(&0u16.to_le_bytes()); // extra len
        central.extend_from_slice(&0u16.to_le_bytes()); // comment len
        central.extend_from_slice(&0u16.to_le_bytes()); // disk number start
        central.extend_from_slice(&0u16.to_le_bytes()); // internal attrs
        central.extend_from_slice(&(unix_mode << 16).to_le_bytes()); // external attrs (Unix mode)
        central.extend_from_slice(&offset.to_le_bytes());
        central.extend_from_slice(name_b);
    }

    let cd_offset = out.len() as u32;
    let cd_size = central.len() as u32;
    out.extend_from_slice(&central);

    // End of central directory record
    out.extend_from_slice(&0x0605_4b50u32.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // disk number
    out.extend_from_slice(&0u16.to_le_bytes()); // cd start disk
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    out.extend_from_slice(&cd_size.to_le_bytes());
    out.extend_from_slice(&cd_offset.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes()); // comment len
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &b in data {
        crc ^= b as u32;
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xEDB8_8320 & mask);
        }
    }
    !crc
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_matches_tools_and_keeps_token_sensitive() {
        let m = manifest_json(Some("/tmp/demo-data"));
        assert_eq!(m["manifest_version"], "0.3");
        assert_eq!(m["name"], "teambrew");
        assert_eq!(m["version"], VERSION);
        assert_eq!(m["server"]["type"], "binary");
        assert_eq!(m["server"]["entry_point"], "server/teambrew");
        assert_eq!(m["server"]["mcp_config"]["env"]["TEAMBREW_TOKEN"], "${user_config.teambrew_token}");
        assert_eq!(m["user_config"]["teambrew_token"]["sensitive"], true);
        assert_eq!(m["user_config"]["teambrew_token"]["required"], true);
        assert_eq!(m["user_config"]["data_dir"]["type"], "directory");
        assert_eq!(m["user_config"]["data_dir"]["default"], "/tmp/demo-data");
        assert_eq!(m["compatibility"]["platforms"], json!(["linux"]));
        let defs = tools::definitions();
        let listed = m["tools"].as_array().unwrap();
        assert_eq!(listed.len(), defs.len());
        for (d, t) in defs.iter().zip(listed.iter()) {
            assert_eq!(t["name"], d.name);
            assert_eq!(t["description"], d.description);
            // The MCPB schema allows only these two keys in a tool entry.
            let keys: Vec<&String> = t.as_object().unwrap().keys().collect();
            assert_eq!(keys, ["description", "name"], "{t}");
        }
    }

    #[test]
    fn bundle_zip_has_no_token_and_valid_headers() {
        let dir = tempfile::tempdir().unwrap();
        let fake_bin = dir.path().join("teambrew");
        std::fs::write(&fake_bin, b"#!/bin/sh\necho ok\n").unwrap();
        let bytes = build_bundle(&fake_bin, None).unwrap();
        assert_eq!(&bytes[0..4], b"PK\x03\x04");
        assert!(!String::from_utf8_lossy(&bytes).contains("crw_"));
        assert!(bytes.windows(13).any(|w| w == b"manifest.json"));
        assert!(bytes.windows(8).any(|w| w == b"icon.png"));
        assert!(bytes.windows(15).any(|w| w == b"server/teambrew"));
    }
}
