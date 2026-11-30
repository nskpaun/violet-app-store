//! Read a single revision of a Violet Python app. Blob IDs come from the same tree.
use ring::digest::{digest, Context, SHA1_FOR_LEGACY_USE_ONLY, SHA256};
use serde_json::Value;
use std::{fs, time::{Duration, Instant}};

const LIMIT: usize = 256 * 1024;

pub fn hash(bytes: &[u8]) -> String {
    digest(&SHA256, bytes).as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

fn json(url: &str) -> Result<Value, String> {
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
        if r.status != 200 { return Err(format!("Download returned HTTP {}", r.status)); }
        self.verify(&r.body)?;
        Ok(r.body)
    }

    fn verify(&self, bytes: &[u8]) -> Result<(), String> {
        if bytes.len() != self.size { return Err("Incomplete download".into()); }
        // GitHub identifies Git blobs by SHA-1 over the object header and body.
        let mut hash = Context::new(&SHA1_FOR_LEGACY_USE_ONLY);
        hash.update(format!("blob {}\0", self.size).as_bytes());
        hash.update(bytes);
        let id: String = hash.finish().as_ref().iter().map(|b| format!("{b:02x}")).collect();
        if !self.sha.eq_ignore_ascii_case(&id) { return Err("Download does not match repository".into()); }
        Ok(())
    }
}

pub struct App {
    repo: String,
    script: Blob,
    manifest: Option<Blob>,
    title: Option<Blob>,
}

pub fn discover(repo: &str) -> Result<Option<App>, String> {
    let base = format!("https://api.github.com/repos/{repo}/git/trees");
    discover_with(repo, |revision| json(&format!("{base}/{revision}")))
}

fn entries(tree: &Value) -> Result<&[Value], String> {
    if tree["truncated"] == true { return Err("Repository tree incomplete".into()); }
    tree["tree"].as_array().map(Vec::as_slice).ok_or_else(|| "Missing GitHub tree".into())
}

fn discover_with(repo: &str, mut get: impl FnMut(&str) -> Result<Value, String>) -> Result<Option<App>, String> {
    let root = get("HEAD")?;
    let files = entries(&root)?;
    if files.iter().any(|e| e["path"] == "main.py") {
        return from_dir(repo, files, "").map(Some);
    }
    let Some(python) = files.iter().find(|e| e["path"] == "python" && e["type"] == "tree") else {
        return Ok(None);
    };
    let id = python["sha"].as_str().filter(|s| s.len() == 40 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .ok_or("Invalid Python directory")?;
    let subtree = get(&format!("{id}?recursive=1"))?;
    let files = entries(&subtree)?;
    let mut dirs = files.iter().filter_map(|e| e["path"].as_str()?.strip_suffix("/main.py"))
        .filter(|dir| !dir.is_empty() && !dir.contains('/'));
    let Some(dir) = dirs.next() else { return Ok(None); };
    if dirs.next().is_some() { return Err("Multiple Python apps in repo".into()); }
    from_dir(repo, files, &format!("{dir}/")).map(Some)
}

fn from_dir(repo: &str, entries: &[Value], dir: &str) -> Result<App, String> {
    Ok(App {
        repo: repo.into(),
        script: blob(entries, &format!("{dir}main.py"), LIMIT)?.ok_or("Missing main.py")?,
        manifest: blob(entries, &format!("{dir}manifest.txt"), 2048)?,
        title: blob(entries, &format!("{dir}app.txt"), 512)?,
    })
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
    pub fn install(&self) -> Result<InstallRequest, String> {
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
        let request = InstallRequest { command: format!("install-app {name} {sum} {title}") };
        let result = fs::write(&path, &data).map_err(|_| String::from("Couldn't save download"))
            .and_then(|()| request.submit());
        let _ = fs::remove_file(path);
        result
    }
}

/// An identical submission can retry interpreter setup after the download was removed.
#[derive(Clone)]
pub struct InstallRequest { command: String }

impl InstallRequest {
    pub fn submit(self) -> Result<Self, String> {
        let start = Instant::now();
        loop {
            let answer = match violet::sys("consent install-apps").as_str() {
                "allow" => violet::sys(&self.command),
                "pending" => "pending".into(),
                "deny" => return Err("Install permission denied".into()),
                _ => return Err("Update VioletOS to install".into()),
            };
            match answer.as_str() {
                "ok" => return Ok(self),
                "pending" | "error busy" if start.elapsed() < Duration::from_secs(120) => std::thread::sleep(Duration::from_millis(300)),
                "pending" | "error busy" => return Err("Permission timed out".into()),
                "" => return Err("Installer unavailable".into()),
                _ if answer.contains("unknown") => return Err("Update VioletOS to install".into()),
                _ => return Err(answer.trim_start_matches("error ").into()),
            }
        }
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
        let id = "c".repeat(40);
        let nested = json!({"tree": [{"path": "python", "type": "tree", "sha": id}]});
        let discover = |paths: &[&str]| discover_with("user/apps", |revision| {
            if revision == "HEAD" { return Ok(nested.clone()); }
            assert_eq!(revision, format!("{id}?recursive=1"));
            Ok(tree(paths))
        });
        let app = discover(&["tally/main.py", "tally/manifest.txt", "app.txt"]).unwrap().unwrap();
        assert!(app.manifest.is_some() && app.title.is_none());
        assert!(discover(&["a/main.py", "b/main.py"]).is_err());
        assert!(discover_with("user/rust", |_| Ok(tree(&["src/main.rs"]))).unwrap().is_none());
        let mut root = tree(&["main.py"]);
        assert!(discover_with("user/root", |_| Ok(root.clone())).unwrap().is_some());
        root["tree"][0]["mode"] = json!("120000");
        assert!(discover_with("user/root", |_| Ok(root.clone())).is_err());
    }

    #[test]
    fn verifies_git_blob_identity_even_for_equal_length_content() {
        let blob = Blob { sha: "ce013625030ba8dba906f756967f9e9ca394464a".into(), size: 6 };
        assert!(blob.verify(b"hello\n").is_ok());
        assert!(blob.verify(b"other\n").is_err());
    }

    #[test]
    fn packages_script_and_permissions_for_the_phone() {
        let program = package(b"#!/usr/bin/env python3\r\nprint(1)\n", Some(b"caps: net\n")).unwrap();
        assert_eq!(program, b"#!/bin/python3\nprint(1)\ncaps: net\n\x0a\x00VMF1");
        assert!(package(b"\0", None).is_err());
        assert!(package(b"#!/usr/bin/python3", None).is_err());
    }
}
