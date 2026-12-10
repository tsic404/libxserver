//! Pixman region oracle for XFIXES geometry checks (AC-76).
//!
//! The oracle binary is compiled from `tests/c/pixman_region_oracle.c` on
//! demand.  Pixman is a test oracle only; it is never part of libxserver or
//! the acceptance crate's runtime.

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};

use crate::ensure;
use crate::harness::repo_root;
use crate::shape_wire::{rect, Rect};

pub struct Oracle {
    child: Child,
    stdin: ChildStdin,
    stdout: BufReader<ChildStdout>,
    next_id: u32,
}

const ORACLE_BINARY: &str = "pixman_region_oracle";

static NEXT_BUILD: AtomicU32 = AtomicU32::new(0);

/// Compile to a unique staging path and publish with one atomic rename.
/// Parallel tests otherwise execute a file another thread is still writing and
/// fail with `Text file busy` (ETXTBSY).
fn build_oracle(root: &Path, dir: &Path, binary: &Path) -> Result<(), String> {
    let cflags = pkg_config("--cflags")?;
    let libs = pkg_config("--libs")?;
    let staging = dir.join(format!(
        "{ORACLE_BINARY}.{}.{}",
        std::process::id(),
        NEXT_BUILD.fetch_add(1, Ordering::Relaxed)
    ));
    let mut command = Command::new("cc");
    command.args(["-std=c11", "-Wall", "-Wextra"]);
    command.args(cflags.split_whitespace());
    command.arg(root.join("tests/c/pixman_region_oracle.c"));
    command.args(libs.split_whitespace());
    command.arg("-o").arg(&staging);
    let output = command
        .output()
        .map_err(|error| format!("compile pixman oracle: {error}"))?;
    if !output.status.success() {
        let _ = std::fs::remove_file(&staging);
        return Err(format!(
            "pixman oracle failed to build: {}",
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    std::fs::rename(&staging, binary).map_err(|error| {
        let _ = std::fs::remove_file(&staging);
        format!("publish pixman oracle: {error}")
    })
}

impl Oracle {
    pub fn new() -> Result<Self, String> {
        let root = repo_root();
        let dir = root.join("target/acceptance/pixman-oracle");
        std::fs::create_dir_all(&dir).map_err(|error| error.to_string())?;
        let binary = dir.join(ORACLE_BINARY);
        if !binary.is_file() {
            build_oracle(&root, &dir, &binary)?;
        }
        let mut child = Command::new(&binary)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("start pixman oracle: {error}"))?;
        let stdin = child.stdin.take().ok_or("oracle stdin")?;
        let stdout = BufReader::new(child.stdout.take().ok_or("oracle stdout")?);
        Ok(Self {
            child,
            stdin,
            stdout,
            next_id: 100,
        })
    }

    pub fn allocate(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn run(&mut self, line: &str) -> Result<Vec<String>, String> {
        writeln!(self.stdin, "{line}").map_err(|error| error.to_string())?;
        self.stdin.flush().map_err(|error| error.to_string())?;
        let mut lines = Vec::new();
        loop {
            let mut response = String::new();
            let count = self
                .stdout
                .read_line(&mut response)
                .map_err(|error| error.to_string())?;
            ensure!(count != 0, "oracle closed while running `{line}`");
            let response = response.trim();
            if response == "end" {
                break;
            }
            if response == "error" {
                return Err(format!("oracle rejected `{line}`"));
            }
            lines.push(response.to_owned());
        }
        Ok(lines)
    }

    pub fn create(&mut self, id: u32, rectangle: Rect) -> Result<(), String> {
        self.run(&format!(
            "create {id} {} {} {} {}",
            rectangle.x, rectangle.y, rectangle.width, rectangle.height
        ))?;
        Ok(())
    }

    /// Build one region from a rectangle list exactly as `CreateRegion`
    /// defines it: the union of every input rectangle.
    pub fn region_from_rects(&mut self, rectangles: &[Rect]) -> Result<u32, String> {
        let mut current = self.allocate();
        self.create(
            current,
            rectangles.first().copied().unwrap_or(rect(0, 0, 0, 0)),
        )?;
        for rectangle in rectangles.iter().skip(1) {
            let next = self.allocate();
            self.create(next, *rectangle)?;
            let merged = self.allocate();
            self.union(current, next, merged)?;
            current = merged;
        }
        Ok(current)
    }

    pub fn copy_into(&mut self, source: u32, destination: u32) -> Result<(), String> {
        self.run(&format!("copy {source} {destination}"))?;
        Ok(())
    }

    /// Replace `destination` with the extents rectangle of `source`.
    pub fn extents_region(&mut self, source: u32, destination: u32) -> Result<(), String> {
        self.run(&format!("extentscopy {source} {destination}"))?;
        Ok(())
    }

    pub fn union(&mut self, left: u32, right: u32, destination: u32) -> Result<(), String> {
        self.run(&format!("union {left} {right} {destination}"))?;
        Ok(())
    }

    pub fn intersect(&mut self, left: u32, right: u32, destination: u32) -> Result<(), String> {
        self.run(&format!("intersect {left} {right} {destination}"))?;
        Ok(())
    }

    pub fn subtract(&mut self, left: u32, right: u32, destination: u32) -> Result<(), String> {
        self.run(&format!("subtract {left} {right} {destination}"))?;
        Ok(())
    }

    pub fn translate(&mut self, region: u32, dx: i16, dy: i16) -> Result<(), String> {
        self.run(&format!("translate {region} {dx} {dy}"))?;
        Ok(())
    }

    pub fn fetch(&mut self, region: u32) -> Result<(Rect, Vec<Rect>), String> {
        let lines = self.run(&format!("fetch {region}"))?;
        let mut extents = None;
        let mut rectangles = Vec::new();
        for line in lines {
            let mut parts = line.split_whitespace();
            match parts.next() {
                Some("extents") => {
                    let values = parse_rect(&mut parts)?;
                    extents = Some(values);
                }
                Some("rect") => rectangles.push(parse_rect(&mut parts)?),
                _ => return Err(format!("unexpected oracle line `{line}`")),
            }
        }
        Ok((extents.ok_or("oracle printed no extents")?, rectangles))
    }

    pub fn extents(&mut self, region: u32) -> Result<Rect, String> {
        let lines = self.run(&format!("extents {region}"))?;
        let line = lines.first().ok_or("oracle printed no extents")?;
        let mut parts = line.split_whitespace();
        ensure!(
            parts.next() == Some("extents"),
            "oracle extents line `{line}`"
        );
        parse_rect(&mut parts)
    }
}

impl Drop for Oracle {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn parse_rect<'a>(parts: &mut impl Iterator<Item = &'a str>) -> Result<Rect, String> {
    let mut values = [0i32; 4];
    for value in &mut values {
        *value = parts
            .next()
            .ok_or("short oracle rectangle")?
            .parse()
            .map_err(|error| format!("oracle rectangle: {error}"))?;
    }
    Ok(rect(
        values[0] as i16,
        values[1] as i16,
        values[2] as u16,
        values[3] as u16,
    ))
}

fn pkg_config(flag: &str) -> Result<String, String> {
    let output = Command::new("pkg-config")
        .args([flag, "pixman-1"])
        .output()
        .map_err(|error| format!("pkg-config pixman-1: {error}"))?;
    ensure!(
        output.status.success(),
        "pkg-config {flag} pixman-1 failed; install the pixman development package"
    );
    Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
