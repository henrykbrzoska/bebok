//! End-to-end: a fake Xdebug engine connects to the listener and is driven
//! through the manager API.

use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;

use super::*;

fn temp_root() -> PathBuf {
    let dir = std::env::temp_dir().join(format!("bebok-xdebug-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(dir.join("src/index.php"), "<?php\n$a = 1;\necho $a;\n").unwrap();
    PathBuf::from(crate::util::normalize_path(&dir))
}

fn cfg() -> XdebugConfig {
    XdebugConfig {
        enabled: true,
        port: 0,
        bind: "127.0.0.1".into(),
        servers: vec![XdebugServer {
            name: "docker".into(),
            mappings: vec![PathMapping {
                remote: "/var/www/html".into(),
                local: ".".into(),
            }],
            ..Default::default()
        }],
        ..Default::default()
    }
}

async fn send(w: &mut tokio::net::tcp::OwnedWriteHalf, xml: &str) {
    let body = format!("<?xml version=\"1.0\" encoding=\"iso-8859-1\"?>\n{xml}");
    let packet = format!("{}\0{}\0", body.len(), body);
    w.write_all(packet.as_bytes()).await.unwrap();
}

/// Minimal Xdebug: answers the commands the session sends; records the
/// commands it saw.
async fn fake_engine(port: u16) -> Vec<String> {
    let stream = TcpStream::connect(("127.0.0.1", port)).await.unwrap();
    let (r, mut w) = stream.into_split();
    let mut r = BufReader::new(r);
    send(
        &mut w,
        r#"<init xmlns="urn:debugger_protocol_v1" fileuri="file:///var/www/html/src/index.php" language="PHP" protocol_version="1.0" appid="1" idekey="bebok"/>"#,
    )
    .await;
    let mut seen = Vec::new();
    loop {
        let mut buf = Vec::new();
        if r.read_until(0, &mut buf).await.unwrap() == 0 {
            break;
        }
        buf.pop();
        let line = String::from_utf8(buf).unwrap();
        let mut words = line.split(' ');
        let cmd = words.next().unwrap().to_string();
        let tid = line
            .split(" -i ")
            .nth(1)
            .and_then(|s| s.split(' ').next())
            .unwrap()
            .to_string();
        seen.push(line.clone());
        let ok = |extra: &str| {
            format!(
                r#"<response xmlns:xdebug="https://xdebug.org/dbgp/xdebug" command="{cmd}" transaction_id="{tid}" {extra}"#
            )
        };
        match cmd.as_str() {
            "breakpoint_set" => send(&mut w, &format!("{} id=\"77\"/>", ok(""))).await,
            "run" => {
                send(&mut w, &format!(r#"{}><xdebug:message filename="file:///var/www/html/src/index.php" lineno="3"/></response>"#, ok(r#"status="break" reason="ok""#))).await
            }
            "stack_get" => {
                send(&mut w, &format!(r#"{}><stack where="{{main}}" level="0" type="file" filename="file:///var/www/html/src/index.php" lineno="3"/></response>"#, ok(""))).await
            }
            "context_get" => {
                send(&mut w, &format!(r#"{}><property name="$a" fullname="$a" type="int"><![CDATA[1]]></property></response>"#, ok(""))).await
            }
            "eval" => {
                send(&mut w, &format!(r#"{}><property type="int"><![CDATA[2]]></property></response>"#, ok(""))).await
            }
            "stop" => {
                send(&mut w, &format!("{}/>", ok(r#"status="stopped" reason="ok""#))).await;
                break;
            }
            _ => send(&mut w, &format!("{} success=\"1\"/>", ok(""))).await,
        }
    }
    seen
}

#[test]
fn clean_relative_rejects_escapes() {
    assert_eq!(clean_relative("./src\\a.php").unwrap(), "src/a.php");
    assert!(clean_relative("../x.php").is_err());
    assert!(clean_relative("/etc/passwd").is_err());
    assert!(clean_relative("C:/x.php").is_err());
}

#[tokio::test]
async fn breakpoints_persist_and_toggle() {
    let root = temp_root();
    let m = XdebugManager::global();
    let bp = m.add_breakpoint(&root, "src/index.php", 3, None).unwrap();
    assert!(breakpoints_path(&root).exists());
    assert_eq!(load_breakpoints(&root), vec![bp.clone()]);
    assert!(
        m.toggle_breakpoint(&root, "src/index.php", 3)
            .unwrap()
            .is_none()
    );
    assert!(m.breakpoints(&root).is_empty());
    let again = m
        .toggle_breakpoint(&root, "src/index.php", 2)
        .unwrap()
        .unwrap();
    let upd = m
        .update_breakpoint(&root, &again.id, Some(false), Some("$a > 1".into()))
        .unwrap();
    assert!(!upd.enabled);
    assert_eq!(upd.condition.as_deref(), Some("$a > 1"));
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn listen_refuses_when_disabled() {
    let root = temp_root();
    let m = XdebugManager::global();
    m.configure(&root, XdebugConfig::default());
    assert!(m.listen(&root).await.is_err());
    let _ = std::fs::remove_dir_all(&root);
}

#[tokio::test]
async fn full_session_against_fake_engine() {
    let root = temp_root();
    let m = XdebugManager::global();
    m.configure(&root, cfg());
    m.add_breakpoint(&root, "src/index.php", 3, Some("$a == 1".into()))
        .unwrap();
    let status = m.listen(&root).await.unwrap();
    let port = status["port"].as_u64().unwrap() as u16;
    assert!(port > 0);

    let engine = tokio::spawn(fake_engine(port));

    // Wait for the session to hit the breakpoint.
    let session = {
        let mut found = None;
        for _ in 0..100 {
            if let Ok(s) = m.session(&root, None)
                && s.state() == SessionState::Break
            {
                found = Some(s);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        found.expect("session never paused")
    };
    let info = session.info();
    assert_eq!(info.server.as_deref(), Some("docker"));
    assert_eq!(info.entry.as_deref(), Some("src/index.php"));
    assert_eq!(info.file.as_deref(), Some("src/index.php"));
    assert_eq!(info.line, Some(3));

    let frames = session.stack().await.unwrap();
    assert_eq!(frames[0].function, "{main}");
    assert_eq!(frames[0].file.as_deref(), Some("src/index.php"));

    let vars = session.context(0, 0).await.unwrap();
    assert_eq!(vars[0].name, "$a");
    assert_eq!(vars[0].value.as_deref(), Some("1"));

    let r = session.eval("$a + 1").await.unwrap().unwrap();
    assert_eq!(r.value.as_deref(), Some("2"));

    session.stop().await;
    let seen = tokio::time::timeout(Duration::from_secs(5), engine)
        .await
        .unwrap()
        .unwrap();
    let bp = seen
        .iter()
        .find(|l| l.starts_with("breakpoint_set"))
        .expect("breakpoint not sent");
    assert!(bp.contains("-t conditional"), "{bp}");
    assert!(
        bp.contains("\"file:///var/www/html/src/index.php\""),
        "{bp}"
    );
    assert!(bp.contains("-n 3"), "{bp}");
    assert!(seen.iter().any(|l| l.starts_with("stdout -i")));
    assert_eq!(session.state(), SessionState::Stopped);

    m.unlisten(&root);
    assert!(!m.is_listening(&root));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn breakpoints_snap_to_the_next_executable_line() {
    let root = std::env::temp_dir().join(format!("bebok-xd-snap-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(
        root.join("a.php"),
        "<?php\n/**\n * doc\n */\nfunction f($x)\n{\n    $y = $x + 1;\n    if ($y) {\n        return $y;\n    }\n\n    return 0;\n}\n",
    )
    .unwrap();
    let line = |l| super::executable_line(&root, "a.php", l);
    assert_eq!(
        line(1),
        7,
        "<?php + docblock + declaration skip to the body"
    );
    assert_eq!(line(7), 7);
    assert_eq!(line(10), 12, "closing brace and blank line");
    assert_eq!(super::executable_line(&root, "notes.txt", 3), 3);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn php_projects_get_xdebug_and_ddev_mapping_by_default() {
    let root = std::env::temp_dir().join(format!("bebok-xd-ddev-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(root.join(".ddev")).unwrap();
    std::fs::write(
        root.join(".ddev/config.yaml"),
        "name: shop\ndocroot: htdocs\n",
    )
    .unwrap();
    let cfg = XdebugConfig::resolve(&root, &serde_json::Value::Null);
    assert!(cfg.enabled);
    let ddev = cfg
        .servers
        .iter()
        .find(|s| s.name == config::DDEV_SERVER)
        .unwrap();
    assert_eq!(ddev.host, "https://shop.ddev.site");
    assert_eq!(ddev.mappings[0].remote, "/var/www/html");
    // An explicit `enabled: false` is respected; a wrong mapping still resolves via ddev.
    let cfg = XdebugConfig::resolve(
        &root,
        &serde_json::json!({ "enabled": false, "servers": [{ "name": "x",
            "mappings": [{ "remote": "/var/www/html", "local": "htdocs" }] }] }),
    );
    assert!(!cfg.enabled);
    std::fs::create_dir_all(root.join("htdocs")).unwrap();
    std::fs::write(root.join("htdocs/index.php"), "<?php\n").unwrap();
    let s = config::select_server(&root, &cfg.servers, "file:///var/www/html/htdocs/index.php")
        .unwrap();
    assert_eq!(s.name, config::DDEV_SERVER);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn stdin_sessions_through_a_tunnel_use_the_tunnelled_server() {
    let srv = |name: &str, tunnel: bool| XdebugServer {
        name: name.into(),
        mappings: vec![config::PathMapping {
            remote: "/srv".into(),
            local: ".".into(),
        }],
        tunnel: tunnel.then(|| {
            serde_json::from_value(serde_json::json!({ "enabled": true, "target": "h" })).unwrap()
        }),
        ..Default::default()
    };
    let servers = vec![
        srv(config::DDEV_SERVER, false),
        srv("dev4", true),
        srv("other", false),
    ];
    assert_eq!(
        config::fallback_server(&servers, "127.0.0.1:5000")
            .unwrap()
            .name,
        "dev4"
    );
    assert!(
        config::fallback_server(&servers, "172.17.0.2:5000").is_none(),
        "two candidates"
    );
    let one = vec![srv(config::DDEV_SERVER, false), srv("only", false)];
    assert_eq!(
        config::fallback_server(&one, "172.17.0.2:5000")
            .unwrap()
            .name,
        "only"
    );
}
