//! Read a single revision of a Violet Python app. Blob IDs come from the same tree.
use ring::digest::{digest, SHA256};
use serde_json::Value;
use std::{fs, time::{Duration, Instant}};

const LIMIT: usize = 256 * 1024;

pub fn hash(bytes: &[u8]) -> String {
    digest(&SHA256, bytes).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

pub fn json(url: &str) -> Result<Value, String> {
    let r = violet::http::get(url, &[("Accept", "application/vnd.github+json")])
        .map_err(|_| "Couldn't reach GitHub".to_owned())?;
    if r.status != 200 { return Err(format!("GitHub returned HTTP {}", r.status)); }
    serde_json::from_slice(&r.body).map_err(|_| "Invalid GitHub response".into())
}

struct Blob { sha: String, size: usize }

fn blob(entries: &[Value], path: &str, limit: usize) -> Result<Option<Blob>, String> {
    let Some(entry) = entries.iter().find(|e| e["path"].as_str() == Some(path)) else { return Ok(None) };
    let sha = entry["sha"].as_str().unwrap_or("");
    let size = entry["size"].as_u64().unwrap_or(u64::MAX);
    if !matches!(entry["mode"].as_str(), Some("100644" | "100755")) || sha.len() != 40 ||
        !sha.bytes().all(|b| b.is_ascii_hexdigit()) || size > limit as u64 {
        return Err(format!("Unsupported {path}"));
    }
    Ok(Some(Blob { sha: sha.into(), size: size as usize }))
}

impl Blob {
    fn download(&self, repo: &str) -> Result<Vec<u8>, String> {
        let url = format!("https://api.github.com/repos/{repo}/git/blobs/{}", self.sha);
        let r = violet::http::get(&url, &[("Accept", "application/vnd.github.raw+json")])
            .map_err(|_| "Download failed".to_owned())?;
        if r.status != 200 || r.body.len() != self.size { return Err("Incomplete download".into()); }
        Ok(r.body)
    }
}

pub struct App {
    repo: String,
    script: Blob,
    manifest: Option<Blob>,
    title: Option<Blob>,
}

pub fn discover(repo: &str) -> Result<Option<App>, String> {
    let tree = json(&format!("https://api.github.com/repos/{repo}/git/trees/HEAD?recursive=1"))?;
    from_tree(repo, &tree)
}

fn from_tree(repo: &str, tree: &Value) -> Result<Option<App>, String> {
    if tree["truncated"] == true { return Err("Repository tree incomplete".into()); }
    let entries = tree["tree"].as_array().ok_or("Missing GitHub tree")?;
    let dir = if entries.iter().any(|e| e["path"] == "main.py") { String::new() } else {
        let mut matches = entries.iter().filter_map(|e| e["path"].as_str()?.strip_prefix("python/")?.strip_suffix("/main.py"))
            .filter(|s| !s.is_empty() && !s.contains('/'));
        let Some(name) = matches.next() else { return Ok(None) };
        if matches.next().is_some() { return Err("Multiple Python apps in repo".into()); }
        format!("python/{name}/")
    };
    Ok(Some(App {
        repo: repo.into(),
        script: blob(entries, &format!("{dir}main.py"), LIMIT)?.ok_or("Missing main.py")?,
        manifest: blob(entries, &format!("{dir}manifest.txt"), 2048)?,
        title: blob(entries, &format!("{dir}app.txt"), 512)?,
    }))
}

fn package(source: &[u8], manifest: Option<&[u8]>) -> Result<Vec<u8>, String> {
    let source = std::str::from_utf8(source).map_err(|_| "main.py requires UTF-8")?;
    let body = if source.starts_with("#!") { source.split_once('\n').map_or("", |(_, body)| body) } else { source };
    if body.trim().is_empty() || body.contains('\0') { return Err("Invalid main.py".into()); }
    let mut program = b"#!/bin/python3\n".to_vec();
    program.extend_from_slice(body.as_bytes());
    // Always supply an explicit envelope, including for an app with no capabilities.
    let manifest = manifest.unwrap_or_default();
    std::str::from_utf8(manifest).map_err(|_| "Invalid manifest.txt")?;
    program.extend_from_slice(manifest);
    program.extend_from_slice(&(manifest.len() as u16).to_le_bytes());
    program.extend_from_slice(b"VMF1");
    if program.len() > LIMIT { return Err("App exceeds 256 KiB".into()); }
    Ok(program)
}

impl App {
    pub fn install(&self) -> Result<String, String> {
        let manifest = self.manifest.as_ref().map(|b| b.download(&self.repo)).transpose()?;
        let data = package(&self.script.download(&self.repo)?, manifest.as_deref())?;
        let title = match &self.title {
            Some(b) => String::from_utf8(b.download(&self.repo)?).map_err(|_| "Invalid app.txt")?,
            None => self.repo.split('/').next_back().unwrap().to_owned(),
        };
        let title: String = title.trim().chars().take(23).collect();
        if title.is_empty() || title.chars().any(char::is_control) { return Err("Invalid app title".into()); }
        let name = format!("py{}", &hash(self.repo.to_ascii_lowercase().as_bytes())[..10]);
        let sum = hash(&data);
        let path = format!("/tmp/get-{sum}");
        let result = (|| {
            fs::write(&path, &data).map_err(|_| "Couldn't save download")?;
            let cmd = format!("install-app {name} {sum} {title}");
            let start = Instant::now();
            loop {
                let answer = match violet::sys("consent install-apps").as_str() {
                    "allow" => violet::sys(&cmd),
                    "pending" => "pending".into(),
                    "deny" => return Err("Install permission denied".into()),
                    _ => return Err("Update VioletOS to install".into()),
                };
                match answer.as_str() {
                    "ok" => return Ok("Installed on Home".into()),
                    "needs-python" => return Ok("Pair a Mac to add Python".into()),
                    "queued-python" => return Ok("Waiting for Mac to add Python".into()),
                    "pending" | "error busy" if start.elapsed() < Duration::from_secs(120) => std::thread::sleep(Duration::from_millis(300)),
                    "pending" | "error busy" => return Err("Permission timed out".into()),
                    "" => return Err("Installer unavailable".into()),
                    _ if answer.contains("unknown") => return Err("Update VioletOS to install".into()),
                    _ => return Err(answer.trim_start_matches("error ").into()),
                }
            }
        })();
        let _ = fs::remove_file(path);
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn tree(paths: &[&str]) -> Value {
        let files: Vec<_> = paths.iter().map(|p| json!({
            "path": p, "size": 42, "mode": "100644", "sha": "a".repeat(40)
        })).collect();
        json!({"tree": files, "truncated": false})
    }

    #[test]
    fn finds_single_app_and_its_matching_metadata() {
        let nested = tree(&["python/tally/main.py", "python/tally/manifest.txt", "app.txt"]);
        let app = from_tree("user/tally", &nested).unwrap().unwrap();
        assert!(app.manifest.is_some() && app.title.is_none());
        assert!(from_tree("user/rust", &tree(&["src/main.rs"])).unwrap().is_none());
        assert!(from_tree("user/apps", &tree(&["python/a/main.py", "python/b/main.py"])).is_err());
        let mut root = tree(&["main.py"]);
        assert!(from_tree("user/root", &root).unwrap().is_some());
        root["tree"][0]["mode"] = json!("120000");
        assert!(from_tree("user/root", &root).is_err());
    }

    #[test]
    fn packages_script_and_permissions_for_the_phone() {
        let program = package(b"#!/usr/bin/env python3\r\nprint(1)\n", Some(b"caps: net\n")).unwrap();
        assert_eq!(program, b"#!/bin/python3\nprint(1)\ncaps: net\n\x0a\x00VMF1");
        assert!(package(b"\0", None).is_err());
        assert!(package(b"#!/usr/bin/python3", None).is_err());
    }
}
