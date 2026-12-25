//! The command, run against a site served here.

use std::{
    collections::HashMap,
    fmt::Write as _,
    io::{BufRead as _, BufReader, Read as _, Write as _},
    net::{TcpListener, TcpStream},
    path::PathBuf,
    process::{Command, Output, Stdio},
    sync::{Arc, Mutex},
    thread,
    time::{Duration, Instant},
};

/// A site: what each path answers, and what was asked.
struct Site {
    port: u16,
    asked: Arc<Mutex<Vec<String>>>,
}

type Answers = HashMap<&'static str, (u16, &'static str, String)>;

/// Serves answers: a status, a header line or none, and a body.
fn serve(answers: impl FnOnce(u16) -> Vec<(&'static str, u16, &'static str, String)>) -> Site {
    let on = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = on.local_addr().unwrap().port();
    let answers: Arc<Answers> = Arc::new(
        answers(port)
            .into_iter()
            .map(|(p, s, h, b)| (p, (s, h, b)))
            .collect(),
    );
    let asked = Arc::new(Mutex::new(Vec::new()));
    let log = asked.clone();
    thread::spawn(move || {
        for c in on.incoming().flatten() {
            let (answers, log) = (answers.clone(), log.clone());
            thread::spawn(move || answer(&c, &answers, &log));
        }
    });
    Site { port, asked }
}

fn answer(c: &TcpStream, answers: &Answers, log: &Mutex<Vec<String>>) {
    let mut from = BufReader::new(c);
    loop {
        let mut head = String::new();
        loop {
            let mut line = String::new();
            if from.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            if line == "\r\n" {
                break;
            }
            head.push_str(&line);
        }
        let path = head.split(' ').nth(1).unwrap_or_default().to_owned();
        log.lock().unwrap().push(head);
        if path == "/slow" {
            #[expect(clippy::disallowed_methods, reason = "a site that does not answer")]
            thread::sleep(Duration::from_secs(30));
        }
        let missing = (404, "", String::new());
        let (status, header, body) = answers.get(path.as_str()).unwrap_or(&missing);
        let header = if header.is_empty() {
            String::new()
        } else {
            format!("{header}\r\n")
        };
        let mut to = c;
        let _ = write!(
            to,
            "HTTP/1.1 {status} X\r\n{header}Content-Length: {}\r\n\r\n{body}",
            body.len()
        );
    }
}

fn command(args: &[&str]) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_jsglean"));
    c.args(args)
        .stdin(Stdio::null())
        .env_remove("HTTP_PROXY")
        .env_remove("ALL_PROXY")
        .env_remove("http_proxy");
    c
}

fn run(args: &[&str]) -> (String, String, i32) {
    read(command(args).output().unwrap())
}

fn read(o: Output) -> (String, String, i32) {
    let text = |b| String::from_utf8(b).unwrap();
    (
        text(o.stdout),
        text(o.stderr),
        o.status.code().unwrap_or(-1),
    )
}

fn feed(args: &[&str], input: &str) -> (String, String, i32) {
    let mut c = command(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(input.as_bytes()).unwrap();
    read(c.wait_with_output().unwrap())
}

/// A directory of its own for a test.
fn dir(name: &str) -> PathBuf {
    let d = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn a_page_is_read_with_the_chunks_it_loads_later() {
    let s = serve(|_| {
        vec![
            ("/app/", 200, "Content-Type: text/html", r#"<base href="/"><script type=importmap>{"imports":{"api":"/m/api.js"}}</script><script type=module src=/main.js></script><script>fetch("/inline")</script><form action=/login method=post></form>"#.into()),
            ("/main.js", 200, "", r#"import{b}from"api";r.p="/";r.u=e=>"js/"+e+"."+{7:"aa"}[e]+".js";r.e(7);fetch(b+"/users/"+id,{method:"DELETE"})"#.into()),
            ("/m/api.js", 200, "", r#"export const b="/api/v2""#.into()),
            ("/js/7.aa.js", 200, "", r#"fetch("/lazy")"#.into()),
        ]
    });
    let (out, err, code) = run(&[
        "-u",
        &format!("http://127.0.0.1:{}/app/", s.port),
        "-built",
        "-rate",
        "1000",
    ]);
    let mut got: Vec<String> = out
        .lines()
        .map(|l| l.replace(&format!("http://127.0.0.1:{}", s.port), ""))
        .collect();
    got.sort();
    assert_eq!(
        (got, code),
        (
            [
                "DELETE /api/v2/users/{x}",
                "GET /inline",
                "GET /lazy",
                "POST /login"
            ]
            .map(Into::into)
            .to_vec(),
            0
        ),
        "{err}"
    );
    assert!(
        s.asked
            .lock()
            .unwrap()
            .iter()
            .all(|h| h.starts_with("GET "))
    );
}

#[test]
fn headers_stay_on_the_site() {
    let other = serve(|_| vec![("/x.js", 200, "", r#"fetch("/other")"#.into())]);
    let to = other.port;
    let s = serve(|port| {
        vec![
            (
                "/",
                200,
                "Content-Type: text/html",
                format!(
                    "<script src=/a.js></script><script src=http://localhost:{to}/x.js></script>"
                ),
            ),
            ("/a.js", 200, "", format!("fetch('/a');//{port}")),
        ]
    });
    let page = format!("http://127.0.0.1:{}/", s.port);
    let (_, err, code) = run(&["-u", &page, "-H", "Cookie: secret=1"]);
    assert!(other.asked.lock().unwrap().is_empty(), "out of scope");
    assert!(
        err.contains("outside -scope") && err.contains("-scope all") && code == 0,
        "{err}"
    );
    let (out, _, _) = run(&["-u", &page, "-H", "Cookie: secret=1", "-scope", "all"]);
    assert!(out.contains("/other"));
    assert!(
        s.asked
            .lock()
            .unwrap()
            .iter()
            .all(|h| h.to_lowercase().contains("cookie: secret=1"))
    );
    let other = other.asked.lock().unwrap();
    assert!(!other.is_empty() && !other.iter().any(|h| h.contains("secret")));
}

#[test]
fn an_http_proxy_is_asked_for_whole_addresses() {
    let page = "Content-Type: text/html";
    let s = serve(|_| {
        vec![
            (
                "http://app.example.com/",
                200,
                page,
                "<script src=/a.js></script>".into(),
            ),
            (
                "http://app.example.com/a.js",
                200,
                "",
                "fetch('/proxied')".into(),
            ),
        ]
    });
    let proxy = format!("http://me:pass@127.0.0.1:{}", s.port);
    let (out, err, code) = run(&["-u", "http://app.example.com/", "-proxy", &proxy]);
    assert_eq!(
        (out.as_str(), code),
        ("GET http://app.example.com/proxied\n", 0),
        "{err}"
    );
    let asked = s.asked.lock().unwrap();
    assert!(
        asked
            .iter()
            .all(|h| h.to_lowercase().contains("\r\nhost: app.example.com\r\n")),
        "{asked:?}"
    );
    assert!(
        asked.iter().all(|h| h.contains("Basic bWU6cGFzcw==")),
        "{asked:?}"
    );
}

#[test]
fn redirects_are_held_to_the_scope() {
    let s = serve(|_| {
        vec![
            ("/", 302, "Location: /home", String::new()),
            (
                "/home",
                200,
                "Content-Type: text/html",
                "<script src=/a.js></script><script src=/loop.js></script>".into(),
            ),
            (
                "/a.js",
                301,
                "Location: http://localhost:1/a.js",
                String::new(),
            ),
            ("/loop.js", 302, "Location: /loop.js", String::new()),
        ]
    });
    let (_, err, code) = run(&[
        "-u",
        &format!("http://127.0.0.1:{}/", s.port),
        "-rate",
        "1000",
    ]);
    assert!(
        err.contains("out of scope") && err.contains("too many redirects") && code == 1,
        "{err}"
    );
}

#[test]
fn the_request_limit_holds_and_is_told() {
    let s = serve(|_| {
        let page = (0..9)
            .map(|i| format!("<script src=/{i}.js></script>"))
            .collect::<Vec<_>>()
            .concat();
        vec![
            ("/", 200, "Content-Type: text/html", page),
            ("/0.js", 200, "", "fetch('/zero')".into()),
        ]
    });
    let page = format!("http://127.0.0.1:{}/", s.port);
    let (out, _, code) = run(&[
        "-u",
        &page,
        "-max-requests",
        "4",
        "-rate",
        "1000",
        "-jsonl",
        "-silent",
    ]);
    assert_eq!((s.asked.lock().unwrap().len(), code), (4, 1));
    let last = out.lines().last().unwrap();
    assert!(
        last.contains(r#""kind":"incomplete""#) && last.contains("-max-requests"),
        "{out}"
    );
}

#[test]
fn a_page_that_answers_every_script_with_html_has_none() {
    let s = serve(|_| {
        vec![
            (
                "/",
                200,
                "Content-Type: text/html",
                "<script src=/a.js></script>".into(),
            ),
            (
                "/a.js",
                200,
                "Content-Type: text/html",
                "<script>fetch('/no')</script>".into(),
            ),
        ]
    });
    let (out, err, code) = run(&["-u", &format!("http://127.0.0.1:{}/", s.port)]);
    assert!(
        out.is_empty() && err.contains("not a script") && code == 1,
        "{out}{err}"
    );
}

#[test]
fn time_is_bounded() {
    let s = serve(|_| {
        vec![(
            "/",
            200,
            "Content-Type: text/html",
            "<script>fetch('/now')</script><script src=/slow></script>".into(),
        )]
    });
    let start = Instant::now();
    let (out, err, code) = run(&[
        "-u",
        &format!("http://127.0.0.1:{}/", s.port),
        "-max-time",
        "3s",
        "-built",
    ]);
    assert!(
        start.elapsed() < Duration::from_secs(4),
        "{:?}",
        start.elapsed()
    );
    assert!(
        out.contains("GET ") && out.contains("/now") && err.contains("time limit") && code == 1,
        "{out}{err}"
    );
}

#[cfg(unix)]
#[test]
fn an_interrupt_keeps_what_was_found() {
    let s = serve(|_| {
        vec![
            (
                "/",
                200,
                "Content-Type: text/html",
                "<script>fetch('/now')</script>".into(),
            ),
            (
                "/wait",
                200,
                "Content-Type: text/html",
                "<script src=/slow></script>".into(),
            ),
        ]
    });
    let at = |p: &str| format!("http://127.0.0.1:{}{p}", s.port);
    let mut c = command(&["-u", &at("/"), "-u", &at("/wait"), "-timeout", "60s"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(c.stdout.take().unwrap());
    let mut first = String::new();
    out.read_line(&mut first).unwrap();
    assert!(first.contains("/now"));
    Command::new("kill")
        .args(["-TERM", &c.id().to_string()])
        .status()
        .unwrap();
    let start = Instant::now();
    assert_eq!(c.wait().unwrap().code(), Some(143));
    assert!(start.elapsed() < Duration::from_secs(5));
}

#[test]
fn hostile_scripts_cost_only_themselves() {
    let d = dir("hostile");
    std::fs::write(
        d.join("deep.js"),
        format!(
            "a={}1{};b='/api/deep'",
            "(".repeat(1_000_000),
            ")".repeat(1_000_000)
        ),
    )
    .unwrap();
    std::fs::write(d.join("good.js"), "fetch('/good')").unwrap();
    std::fs::write(d.join("cut.js"), "fetch('/cut');b='/api/cut';function(").unwrap();
    let (out, err, code) = run(&["-f", d.to_str().unwrap()]);
    assert!(
        out.contains("GET /good") && out.contains("/api/deep") && out.contains("/api/cut"),
        "{out}"
    );
    assert!(
        err.contains("deep.js: ") && !err.contains("good.js") && code == 1,
        "{err}"
    );
}

#[test]
fn parameters_are_named_through_wrappers() {
    let js = r#"const send = (m, p, b) => fetch("/api" + p, {method: m, body: JSON.stringify(b)});
        const http = {get: p => send("GET", p), patch: (p, b) => send("PATCH", p, b)};
        http.get(`/users/${id}?expand=roles`); http.patch("/users/" + id, {name});
        localStorage.setItem("/users/list", JSON.stringify({url: "/users/list", method: "POST"}));"#;
    let out = feed(
        &["-f", "-", "-base", "https://a.test", "-jsonl", "-built"],
        js,
    )
    .0;
    let lines: Vec<serde_json::Value> = out
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(lines.len(), 2, "{out}");
    assert_eq!(
        (&lines[0]["method"], &lines[0]["query"][0]),
        (&"GET".into(), &"expand".into())
    );
    assert_eq!(
        (&lines[1]["method"], &lines[1]["body"][0]),
        (&"PATCH".into(), &"name".into())
    );
}

#[test]
fn scripts_come_from_standard_input_too() {
    assert_eq!(
        feed(
            &["-f", "-", "-base", "https://u:p@a.test/x/"],
            "fetch('/two')"
        ),
        ("GET https://a.test/two\n".into(), String::new(), 0)
    );
    let (out, err, code) = feed(&[], "# none\n\nftp://u:secret@a.test\n");
    assert!(
        out.is_empty()
            && err.contains("not an http(s) URL")
            && !err.contains("secret")
            && code == 1,
        "{err}"
    );
}

#[test]
fn output_can_be_bounded_and_placed() {
    let js = "fetch('/one');\n  fetch('/two',{method:'POST',body:JSON.stringify({n:1})});fetch('/three')";
    let (out, err, _) = feed(&["-f", "-", "-limit", "1", "-jsonl"], js);
    assert!(
        out.lines().count() == 2
            && out.ends_with("{\"count\":2,\"kind\":\"omitted\"}\n")
            && err.contains("2 more routes"),
        "{out}{err}"
    );
    let (out, _, _) = feed(&["-f", "-", "-context"], js);
    assert!(out.contains("POST /two\tstdin:/script.js:2:3\t"), "{out}");
    let (out, _, _) = feed(&["-f", "-", "-summary"], js);
    assert!(
        out.starts_with("3 built, 0 partial, 0 literal\nGET 2, POST 1\n"),
        "{out}"
    );
}

#[test]
fn output_files_are_whole_or_not_there() {
    let d = dir("out");
    let (js, to) = (d.join("a.js"), d.join("o.txt"));
    std::fs::write(&js, "fetch('/one')").unwrap();
    std::fs::write(&to, "old").unwrap();
    let (js, name) = (js.to_str().unwrap(), to.to_str().unwrap());
    assert_eq!(run(&["-f", js, "-o", name]).2, 0);
    assert_eq!(std::fs::read_to_string(&to).unwrap(), "GET /one\n");
    assert_eq!(
        std::fs::read_dir(&d).unwrap().count(),
        2,
        "no temporary file is left"
    );
    assert_eq!(run(&["-f", js, "-o", js]).2, 2);
    assert_eq!(run(&["-f", js, "-o", d.to_str().unwrap()]).2, 1);
}

#[test]
fn the_same_input_gives_the_same_output() {
    let mut js = String::new();
    for i in 0..300 {
        let _ = write!(
            js,
            "const c{i}=(p,o)=>fetch('/api/{i}'+p,o);c{i}('/x/'+id);c{i}('/y',{{method:'PUT'}});"
        );
    }
    let run = |threads: &str| {
        let mut c = command(&["-f", "-", "-jsonl"]);
        c.env("RAYON_NUM_THREADS", threads)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped());
        let mut c = c.spawn().unwrap();
        c.stdin.take().unwrap().write_all(js.as_bytes()).unwrap();
        let mut out = String::new();
        c.stdout.take().unwrap().read_to_string(&mut out).unwrap();
        c.wait().unwrap();
        out
    };
    let one = run("1");
    assert_eq!(one.lines().count(), 600);
    assert!(one == run("3") && one == run("12"));
}

#[test]
fn wrong_lines_and_help_are_told_apart() {
    assert_eq!(run(&["-nope"]).2, 2);
    let (out, err, code) = run(&["-h"]);
    assert!(out.starts_with("jsglean finds") && err.is_empty() && code == 0);
}

/// What Windows PowerShell's `>` writes.
#[test]
fn wide_files_are_read() {
    let dir = std::env::temp_dir().join(format!("jsglean-wide-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let write = |name: &str, text: &str, unit: fn(u16) -> [u8; 2]| {
        let at = dir.join(name);
        let wide = format!("\u{feff}{text}");
        std::fs::write(&at, wide.encode_utf16().flat_map(unit).collect::<Vec<_>>()).unwrap();
        at.to_str().unwrap().to_owned()
    };
    for unit in [u16::to_le_bytes, u16::to_be_bytes] {
        let js = write("a.js", "fetch('/api/wide')\r\n", unit);
        let (out, err, code) = run(&["-f", &js, "-base", "https://a.test"]);
        assert_eq!(
            (out.trim_end(), err.as_str(), code),
            ("GET https://a.test/api/wide", "", 0)
        );
        let s = serve(|_| {
            vec![(
                "/",
                200,
                "Content-Type: text/html",
                "<script>fetch('/listed')</script>".into(),
            )]
        });
        let list = write(
            "pages.txt",
            &format!("# pages\r\nhttp://127.0.0.1:{}/\r\n", s.port),
            unit,
        );
        let (out, err, code) = run(&["-l", &list]);
        assert!(out.contains("/listed") && code == 0, "{out}{err}");
    }
    std::fs::remove_dir_all(&dir).unwrap();
}
