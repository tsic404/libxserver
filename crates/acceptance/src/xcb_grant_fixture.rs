use std::fs::{self, File};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::thread::sleep;
use std::time::{Duration, Instant};

extern "C" {
    fn close(fd: i32) -> i32;
}

use crate::ensure;
use crate::harness::{repo_root, reset_dir};
use crate::session::xc_misc_server;

/// TC-47: an independently compiled XCB client exercises the deployed wire
/// path. XCB is a client fixture only, not evidence of application reliance.
pub fn run() -> Result<(), String> {
    let root = repo_root();
    let work = root.join("target/acceptance/xcb-grant-fixture");
    reset_dir(&work);
    let source = root.join("tests/c/xcb_xcmisc.c");
    let binary = work.join("xcb_xcmisc");
    let build = Command::new("sh")
        .arg("-c")
        .arg(format!(
            "cc -std=c11 -Wall -Wextra -o '{}' '{}' $(pkg-config --cflags --libs xcb)",
            binary.display(),
            source.display()
        ))
        .current_dir(&work)
        .output()
        .map_err(|error| format!("xcb-xcmisc-grant: compile fixture: {error}"))?;
    ensure!(
        build.status.success(),
        "xcb-xcmisc-grant: XCB fixture failed to build: {}",
        String::from_utf8_lossy(&build.stderr)
    );

    let mut server = xc_misc_server();
    let (server_end, client_end) = UnixStream::pair().map_err(|error| error.to_string())?;
    server
        .adopt(server_end)
        .map_err(|error| error.to_string())?;

    let stdout_path = work.join("fixture.out");
    let stderr_path = work.join("fixture.err");
    let client_fd: OwnedFd = client_end.into();
    let mut command = Command::new(&binary);
    command
        .stdin(Stdio::from(client_fd))
        .stdout(Stdio::from(
            File::create(&stdout_path).map_err(|error| error.to_string())?,
        ))
        .stderr(Stdio::from(
            File::create(&stderr_path).map_err(|error| error.to_string())?,
        ));
    // SAFETY: the fixture only needs fd 0. Closing every other descriptor
    // keeps the child from pinning another test's socket open.
    unsafe {
        command.pre_exec(|| {
            for fd in 3..4096 {
                close(fd);
            }
            Ok(())
        });
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("xcb-xcmisc-grant: run fixture: {error}"))?;

    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        server.run_until_idle();
        if let Some(status) = child.try_wait().map_err(|error| error.to_string())? {
            break status;
        }
        if Instant::now() > deadline {
            let _ = child.kill();
            let _ = child.wait();
            let stderr = fs::read_to_string(&stderr_path).unwrap_or_default();
            return Err(format!("xcb-xcmisc-grant: fixture timed out: {stderr}"));
        }
        sleep(Duration::from_millis(1));
    };

    let stdout = fs::read_to_string(&stdout_path).unwrap_or_default();
    let stderr = fs::read_to_string(&stderr_path).unwrap_or_default();
    ensure!(
        status.success() && stdout.contains("PASS xcb-xcmisc-grant"),
        "xcb-xcmisc-grant: XCB fixture failed ({status}): {stdout}{stderr}"
    );
    print!("{stdout}");
    Ok(())
}
