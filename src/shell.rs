use super::{bridge::Bridge, job};
use alacritty_terminal::grid::Dimensions;
use anyhow::{Result, ensure};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use serde_json::json;
use std::{
    fs,
    io::{Read, Write},
    os::windows::io::{AsRawHandle, OwnedHandle},
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, SyncSender},
    thread,
};
use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;

#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Size(pub u16, pub u16);
impl Dimensions for Size {
    fn columns(&self) -> usize {
        self.0 as usize
    }
    fn screen_lines(&self) -> usize {
        self.1 as usize
    }
    fn total_lines(&self) -> usize {
        self.screen_lines()
    }
}
impl Size {
    fn pty(self) -> PtySize {
        PtySize {
            cols: self.0,
            rows: self.1,
            ..Default::default()
        }
    }
}
pub fn settings() -> PathBuf {
    std::env::var_os("TINY_REMOTE_SETTINGS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join("TinyRemote/panels")
        })
}

fn command(root: &Path, bridge: &Bridge) -> Result<CommandBuilder> {
    let exe = std::env::current_exe()?.with_file_name("tr_agent.exe");
    let path = std::env::var_os("PATH").unwrap_or_default();
    let shell = std::env::split_paths(&path)
        .map(|d| d.join("pwsh.exe"))
        .find(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("powershell.exe"));
    let mut cmd = CommandBuilder::new(shell);
    let workspace = root.join("workspace");
    fs::create_dir_all(&workspace)?;
    let location = root.join("cwd.txt");
    let cwd = fs::read_to_string(&location)
        .ok()
        .map(PathBuf::from)
        .filter(|p| p.is_absolute() && p.is_dir())
        .unwrap_or(workspace);
    cmd.cwd(cwd);
    let claude = root.join("claude.json");
    let opcode = root.join("opencode.json");
    let pi = root.join("tiny-remote-pi.mjs");
    fs::write(
        &claude,
        serde_json::to_vec(&json!({"mcpServers":{"tiny_remote":{
            "command":exe,"env":{"TR_PORT":"${TR_PORT}","TR_TOKEN":"${TR_TOKEN}"}
        }}}))?,
    )?;
    fs::write(
        &opcode,
        serde_json::to_vec(&json!({"mcp":{"tiny_remote":{
            "type":"local","command":[exe],
            "environment":{"TR_PORT":"{env:TR_PORT}","TR_TOKEN":"{env:TR_TOKEN}"}
        }}}))?,
    )?;
    fs::write(
        &pi,
        r#"export default function(pi) {
   pi.registerMcpServer('tiny_remote', {command:process.env.TR_AGENT, args:[], env:{TR_PORT:process.env.TR_PORT,TR_TOKEN:process.env.TR_TOKEN}, exposure:'direct', description:'Control this Tiny Remote viewer. Check status and screen first.'});
 }"#,
    )?;
    cmd.env("TR_LOCATION", location);
    cmd.env("TR_PORT", bridge.port.to_string());
    cmd.env("TR_TOKEN", &bridge.token);
    cmd.env("TR_CLAUDE", claude);
    cmd.env("TR_PI", pi);
    cmd.env("TR_AGENT", &exe);
    cmd.env("OPENCODE_CONFIG", opcode);
    let agent_path = exe.to_string_lossy().replace('\\', "/");
    let literal = if agent_path.contains('\'') {
        serde_json::to_string(&agent_path)?
    } else {
        format!("'{agent_path}'")
    };
    cmd.env(
        "TR_CODEX",
        format!("mcp_servers.tiny_remote={{command={literal},env_vars=['TR_PORT','TR_TOKEN']}}"),
    );
    cmd.env("TERM", "xterm-256color");
    cmd.args([
        "-NoLogo",
        "-NoProfile",
        "-NoExit",
        "-Command",
        include_str!("prompt.ps1"),
    ]);
    Ok(cmd)
}

pub struct Shell {
    _job: OwnedHandle,
    pub out: Receiver<Vec<u8>>,
    pub input: SyncSender<Vec<u8>>,
    resize: SyncSender<Size>,
}
impl Shell {
    pub fn start(root: &Path, bridge: &Bridge, size: Size) -> Result<Self> {
        let job = job::create()?;
        let cmd = command(root, bridge)?;
        let pair = native_pty_system().openpty(size.pty())?;
        let mut reader = pair.master.try_clone_reader()?;
        let mut writer = pair.master.take_writer()?;
        let mut child = pair.slave.spawn_command(cmd)?;
        let assigned = child
            .as_raw_handle()
            .is_some_and(|h| unsafe { AssignProcessToJobObject(job.as_raw_handle(), h) != 0 });
        if !assigned {
            let _ = child.kill();
        }
        ensure!(assigned, "PowerShell job assignment failed");
        drop(pair.slave);
        let (output, out) = mpsc::sync_channel(48);
        let (input, rx) = mpsc::sync_channel::<Vec<u8>>(256);
        let (resize, sizes) = mpsc::sync_channel::<Size>(64);
        thread::spawn(move || {
            let mut bytes = [0; 8192];
            while let Ok(n) = reader.read(&mut bytes) {
                if n == 0 || output.send(bytes[..n].to_vec()).is_err() {
                    break;
                }
            }
        });
        thread::spawn(move || {
            for bytes in rx {
                if writer.write_all(&bytes).is_err() {
                    break;
                }
            }
        });
        thread::spawn(move || {
            while let Ok(first) = sizes.recv() {
                let size = sizes.try_iter().last().unwrap_or(first);
                let _ = pair.master.resize(size.pty());
            }
        });
        thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(Self {
            _job: job,
            out,
            input,
            resize,
        })
    }
    pub fn resize(&self, size: Size) {
        let _ = self.resize.try_send(size);
    }
}
