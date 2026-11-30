mod python;
use std::{sync::mpsc, time::Duration};
use violet::{colors::*, Fonts, Rect, Screen};

const INSTALL: Rect = Rect::new(34, 650, 686, 800);
const OPEN_AGENT: Rect = Rect::new(34, 1000, 686, 1140);
const DETAILS_BACK: Rect = Rect::new(34, 1170, 686, 1310);

fn repo_row(i: usize) -> Rect {
    let y = 304 + i as i32 * 134;
    Rect::new(34, y, 686, y + 120)
}

const PREV: Rect = Rect::new(34, 1170, 235, 1310);
const RELOAD: Rect = Rect::new(257, 1170, 463, 1310);
const NEXT: Rect = Rect::new(485, 1170, 686, 1310);

fn fetch(page: u32) -> Result<(Vec<String>, bool), String> {
    let url = format!("https://api.github.com/search/repositories?q=topic%3Avioletos&per_page=6&page={page}");
    let response = violet::http::get(&url, &[("Accept", "application/vnd.github+json")])
        .map_err(|error| {
            violet::log(&format!("violet-repos: GitHub HTTPS request failed: {error}"));
            "Couldn't reach GitHub".to_string()
        })?;
    if response.status != 200 {
        return Err(format!("GitHub returned HTTP {}", response.status));
    }
    let body = response.text();
    if !body.contains("\"items\"") {
        return Err("Unexpected GitHub response".into());
    }
    let value: serde_json::Value = serde_json::from_str(&body).map_err(|_| "Unexpected GitHub response")?;
    let names = value["items"].as_array().ok_or("Missing repositories")?.iter().filter_map(|item| {
        let name = item["full_name"].as_str()?;
        let (owner, repo) = name.split_once('/')?;
        [owner, repo].iter().all(|s| !s.is_empty() && *s != "." && *s != ".." &&
            s.bytes().all(|b| b.is_ascii_alphanumeric() || b"-_.".contains(&b))).then(|| name.to_owned())
    }).take(6).collect();
    let next = response.header("link").is_some_and(|value| value.contains("rel=\"next\""));
    Ok((names, next))
}

enum Detail {
    Checking,
    Python(std::sync::Arc<python::App>),
    Native,
    Failed(String),
}
enum Update {
    Checked(u64, Result<Option<python::App>, String>),
    Installed(Result<python::InstallRequest, String>),
}

enum InstallState { Available, Installing, NeedsPython(python::InstallRequest), Ready }

fn main() {
    let mut screen = Screen::open().expect("no screen");
    let events = violet::events().expect("no events");
    let fonts = Fonts::load();
    let face = fonts.bold(38.0);
    let small = fonts.bold(36.0);
    let mut c = screen.canvas();
    let (send, receive) = mpsc::channel();
    let mut page = 1u32;
    let mut names: Vec<String> = Vec::new();
    let mut more = false;
    let mut selected: Option<String> = None;
    let (updates, inbox) = mpsc::channel();
    let mut detail = Detail::Checking;
    let mut selection = 0;
    let mut install = InstallState::Available;
    let mut message = String::new();
    let mut install_info = false;
    let mut agent_error = false;
    let mut loading = true;
    let mut status = String::new();
    let load = |page| {
        let send = send.clone();
        std::thread::spawn(move || {
            let _ = send.send(fetch(page));
        });
    };
    load(page);
    loop {
        c.fill(c.bounds(), BACKGROUND);
        violet::header(&mut c, &fonts, "Violet App Store");
        face.draw(&mut c, "GitHub · topic: violetos", 34, 257, ACCENT);
        if let Some(name) = &selected {
            let (owner, repo) = name.split_once('/').expect("validated repository name");
            for (label, baseline, color) in [(repo, 380, INK), (owner, 442, MUTED)] {
                let mut shown = label.to_string();
                if face.width(&shown) > 640 {
                    while face.width(&format!("{shown}…")) > 640 {
                        shown.pop();
                    }
                    shown.push('…');
                }
                face.draw(&mut c, &shown, 34, baseline, color);
            }
            match &detail {
                Detail::Checking => { small.draw(&mut c, "Checking app…", 34, 575, MUTED); }
                Detail::Failed(error) => { small.draw(&mut c, error, 34, 575, MUTED); }
                Detail::Native => {
                    violet::button(&mut c, &face, INSTALL, "Install", PANEL, INK);
                }
                Detail::Python(_) => {
                    small.draw(&mut c, "Python app", 34, 575, MUTED);
                    let label = match install {
                        InstallState::Installing => "Installing…",
                        InstallState::Ready => "Installed",
                        InstallState::NeedsPython(_) => "Retry setup",
                        InstallState::Available => "Get",
                    };
                    violet::button(&mut c, &face, INSTALL, label, ACCENT, BACKGROUND);
                    match install {
                        InstallState::NeedsPython(_) => {
                            small.draw(&mut c, "App added to Home.", 34, 887, INK);
                            small.draw(&mut c, "Connect a Mac to add Python.", 34, 941, INK);
                        }
                        InstallState::Ready => { small.draw(&mut c, "Installed on Home", 34, 887, INK); }
                        _ => { small.draw(&mut c, &message, 34, 887, INK); }
                    }
                }
            }
            if install_info {
                let message = if agent_error {
                    "Couldn't open My Dude"
                } else {
                    "Ask My Dude to build and install"
                };
                small.draw(&mut c, message, 34, 887, INK);
                if !agent_error {
                    small.draw(&mut c, "the repository shown above.", 34, 941, INK);
                }
                violet::button(&mut c, &face, OPEN_AGENT, "Open My Dude", ACCENT, BACKGROUND);
            }
            violet::button(&mut c, &face, DETAILS_BACK, "Back to repositories", PANEL, INK);
        } else {
            if loading {
                face.draw(&mut c, "Loading from GitHub…", 34, 390, INK);
            } else if !status.is_empty() {
                let y = if names.is_empty() { 390 } else { 1142 };
                small.draw(&mut c, &status, 34, y, INK);
            }
            for (i, name) in names.iter().enumerate() {
                let y = 304 + i as i32 * 134;
                c.round_rect(repo_row(i), 22.0, PANEL);
                if let Some((owner, repo)) = name.split_once('/') {
                    for (label, baseline, color) in [(repo, y + 49, INK), (owner, y + 98, MUTED)] {
                        let mut shown = label.to_string();
                        if small.width(&shown) > 600 {
                            while small.width(&format!("{shown}…")) > 600 { shown.pop(); }
                            shown.push('…');
                        }
                        small.draw(&mut c, &shown, 58, baseline, color);
                    }
                }
            }
            violet::button(&mut c, &face, PREV, "Back", PANEL, if page > 1 && !loading { INK } else { MUTED });
            violet::button(&mut c, &face, RELOAD, "Refresh", ACCENT, BACKGROUND);
            violet::button(&mut c, &face, NEXT, "Next", PANEL, if more && !loading { INK } else { MUTED });
        }
        screen.show_all(&c);

        loop {
            if let Ok(update) = inbox.try_recv() {
                match update {
                    Update::Checked(id, result) if id == selection => detail = match result {
                        Ok(Some(app)) => Detail::Python(std::sync::Arc::new(app)),
                        Ok(None) => Detail::Native,
                        Err(error) => Detail::Failed(error),
                    },
                    Update::Checked(..) => continue,
                    Update::Installed(result) => {
                        install = match result {
                            Ok(_) if violet::device::has_python() => InstallState::Ready,
                            Ok(request) => InstallState::NeedsPython(request),
                            Err(error) => {
                                message = error;
                                InstallState::Available
                            }
                        };
                    }
                }
                break;
            }
            if let Ok(result) = receive.try_recv() {
                loading = false;
                match result {
                    Ok((found, next)) => {
                        names = found;
                        more = next;
                        if names.is_empty() { status = "No matching repositories".into(); }
                    }
                    Err(error) => status = error,
                }
                break;
            }
            match events.recv_timeout(Duration::from_millis(100)) {
                Ok(e) if e.focus_gained() || (e.kind == violet::device::LIFECYCLE && e.value == violet::device::APPS_CHANGED) => {
                    if matches!(install, InstallState::NeedsPython(_)) && violet::device::has_python() {
                        install = InstallState::Ready;
                    }
                    break;
                }
                Ok(e) if e.kind == violet::device::TOUCH_DOWN => {
                    if violet::HOME_BOX.contains(e.x, e.y) {
                        violet::home();
                    } else if selected.is_some() {
                        if !matches!(install, InstallState::Installing) && DETAILS_BACK.contains(e.x, e.y) {
                            selected = None;
                            break;
                        }
                        if install_info && OPEN_AGENT.contains(e.x, e.y) {
                            agent_error = violet::sys("open /apps/agent").trim() != "ok";
                            break;
                        }
                        if INSTALL.contains(e.x, e.y) {
                            match &detail {
                                Detail::Python(app) if matches!(install, InstallState::Available | InstallState::NeedsPython(_)) => {
                                    let retry = match &install {
                                        InstallState::NeedsPython(request) => Some(request.clone()),
                                        _ => None,
                                    };
                                    install = InstallState::Installing;
                                    message.clear();
                                    let app = app.clone();
                                    let updates = updates.clone();
                                    std::thread::spawn(move || {
                                        let result = match retry {
                                            Some(request) => request.submit(),
                                            None => app.install(),
                                        };
                                        let _ = updates.send(Update::Installed(result));
                                    });
                                }
                                Detail::Native => install_info = true,
                                _ => {}
                            }
                            break;
                        }
                    } else if !loading {
                        if let Some((_, name)) = names.iter().enumerate()
                            .find(|(i, _)| repo_row(*i).contains(e.x, e.y))
                        {
                            selection += 1;
                            let id = selection;
                            detail = Detail::Checking;
                            install = InstallState::Available;
                            message.clear();
                            let repo = name.clone();
                            let updates = updates.clone();
                            std::thread::spawn(move || {
                                let _ = updates.send(Update::Checked(id, python::discover(&repo)));
                            });
                            selected = Some(name.clone());
                            install_info = false;
                            agent_error = false;
                            break;
                        }
                        if PREV.contains(e.x, e.y) && page > 1 {
                            page -= 1;
                        } else if NEXT.contains(e.x, e.y) && more {
                            page += 1;
                        } else if !RELOAD.contains(e.x, e.y) {
                            continue;
                        }
                        loading = true;
                        names.clear();
                        status.clear();
                        more = false;
                        load(page);
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => return,
                _ => {}
            }
        }
    }
}
