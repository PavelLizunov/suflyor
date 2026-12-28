#![allow(clippy::expect_used, clippy::unwrap_used, clippy::panic)]

use super::generated::{MarkdownBlock, TextAskWindow, TileTone, TileWindow};
use super::*;
use slint::{Model, ModelExt, ModelRc, VecModel};
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixStream;

#[test]
fn values_round_trip() {
    let color = slint::Color::from_argb_u8(0x80, 0x11, 0x22, 0x33);
    assert_eq!(color.to_json(), json!("#11223380"));
    assert_eq!(slint::Color::from_json(&json!("#11223380")), Some(color));
    assert_eq!(
        slint::Color::from_json(&json!("#112233")).map(|c| c.alpha()),
        Some(255)
    );
    assert_eq!(i32::from_json(&json!(4.6)), Some(5));
    assert_eq!(TileTone::Cyan.to_json(), json!("cyan"));
    assert_eq!(
        TileTone::from_json(&json!("violet")),
        Some(TileTone::Violet)
    );
    assert_eq!(TileTone::from_json(&json!("nope")), None);
    let block = MarkdownBlock {
        kind: 2,
        text: "x".into(),
        ..Default::default()
    };
    let wire = block.to_json();
    assert_eq!(wire["display-text"], json!(""));
    assert_eq!(MarkdownBlock::from_json(&wire), Some(block));
}

#[test]
fn unchanged_models_do_not_read_rows_and_replacements_detach() {
    let reads = Rc::new(Cell::new(0));
    let counter = reads.clone();
    let source = Rc::new(VecModel::from((0..1200).collect::<Vec<i32>>()));
    let model = ModelRc::new(source.clone().map(move |row| {
        counter.set(counter.get() + 1);
        row
    }));
    let mut watch = ModelWatch::default();
    MODELS_DIRTY.set(false);
    assert_eq!(watch.read(&model)[1199], 1199);
    for _ in 0..300 {
        assert!(watch.changed(&model).is_none());
    }
    assert_eq!(reads.get(), 1200);
    assert!(!MODELS_DIRTY.get());

    source.set_row_data(1199, 12);
    source.set_row_data(1199, 24);
    assert!(MODELS_DIRTY.take());
    assert_eq!(watch.changed(&model).unwrap()[1199], 24);
    assert_eq!(reads.get(), 2400);
    source.set_row_data(1199, 24);
    assert!(watch.changed(&model).is_none());
    source.remove(1199);
    assert_eq!(
        watch.changed(&model).unwrap().as_array().unwrap().len(),
        1199
    );

    let replacement = Rc::new(VecModel::from((0..1199).collect::<Vec<i32>>()));
    let current = ModelRc::from(replacement.clone());
    watch.read(&current);
    MODELS_DIRTY.set(false);
    source.push(88);
    assert!(!MODELS_DIRTY.get());
    replacement.push(99);
    assert!(MODELS_DIRTY.take());
    assert_eq!(watch.changed(&current).unwrap()[1199], 99);
}

#[test]
fn track_nested_models_even_after_removing_all_rows() {
    let children = Rc::new(VecModel::<SharedString>::default());
    let rows = ModelRc::new(VecModel::from(vec![generated::TermRow {
        items: ModelRc::from(children.clone()),
    }]));
    let mut watch = ModelWatch::default();
    assert_eq!(watch.read(&rows)[0]["items"], json!([]));
    for label in ["one", "two"] {
        children.push(label.into());
        assert_eq!(watch.changed(&rows).unwrap()[0]["items"], json!([label]));
        children.remove(0);
        assert_eq!(watch.changed(&rows).unwrap()[0]["items"], json!([]));
    }
}

fn next(lines: &mut impl Iterator<Item = std::io::Result<String>>) -> Value {
    serde_json::from_str(&lines.next().expect("a line").expect("read")).expect("json")
}

/// One test owns the process-wide platform: Slint allows setting it once.
#[test]
fn windows_mirror_to_the_shell_socket() {
    let dir = std::env::temp_dir().join(format!("suflyor-remote-ui-{}", std::process::id()));
    let socket = dir.join("shell.sock");
    install(&socket).expect("install");
    let client = UnixStream::connect(&socket).expect("connect");
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let deadline = Instant::now() + Duration::from_secs(5);
    while OUTBOX.lock().unwrap().sender.is_none() {
        assert!(Instant::now() < deadline, "shell connection not registered");
        std::thread::sleep(Duration::from_millis(10));
    }
    let mut lines = BufReader::new(client.try_clone().expect("clone")).lines();

    let ask = TextAskWindow::new().expect("window");
    let opened = next(&mut lines);
    assert_eq!(opened["t"], "open");
    assert_eq!(opened["type"], "TextAskWindow");
    let id = opened["win"].as_str().unwrap().to_owned();

    ask.set_active_profile("SRE".into());
    let prop = next(&mut lines);
    assert_eq!(
        (prop["t"].as_str(), prop["name"].as_str()),
        (Some("prop"), Some("active-profile"))
    );
    assert_eq!(prop["value"], "SRE");

    ask.show().expect("show");
    assert_eq!(next(&mut lines)["t"], "show");
    assert!(ask.window().is_visible());

    // A callback fired in QML reaches the Rust handler with its argument.
    let got = Rc::new(RefCell::new(String::new()));
    let sink = got.clone();
    ask.on_submitted(move |q| *sink.borrow_mut() = q.to_string());
    dispatch(&json!({ "t": "call", "win": id, "name": "submitted", "args": ["why?"], "id": 1 }));
    assert_eq!(*got.borrow(), "why?");
    let ret = next(&mut lines);
    assert_eq!(
        (ret["t"].as_str(), ret["id"].as_i64()),
        (Some("ret"), Some(1))
    );

    // A two-way property typed in QML is what Rust reads back.
    dispatch(&json!({ "t": "set", "win": id, "name": "query", "value": "typed" }));
    assert_eq!(ask.get_query(), "typed");

    // A UI function called from Rust goes to the shell.
    ask.invoke_focus();
    let invoke = next(&mut lines);
    assert_eq!(
        (invoke["t"].as_str(), invoke["name"].as_str()),
        (Some("invoke"), Some("focus"))
    );

    // Models edited in place after set_* are diffed and sent.
    let poll_models = || {
        for object in live_objects() {
            object.poll_models();
        }
    };
    let tile = TileWindow::new().expect("tile");
    let tile_id = next(&mut lines)["win"].as_str().unwrap().to_owned();
    let blocks = Rc::new(VecModel::<MarkdownBlock>::default());
    tile.set_blocks(ModelRc::from(blocks.clone()));
    assert_eq!(next(&mut lines)["value"], json!([]));
    blocks.push(MarkdownBlock {
        text: "answer".into(),
        ..Default::default()
    });
    poll_models();
    let changed = next(&mut lines);
    assert_eq!(changed["win"].as_str(), Some(tile_id.as_str()));
    assert_eq!(changed["value"][0]["text"], "answer");

    // Polling a mark keeps the edit buffer. Replacing the model with
    // identical text and no marks must clear it even without a QML client.
    tile.set_marked_count(1);
    tile.set_capture_block_index(0);
    tile.set_capture_text("edited".into());
    let original = blocks.row_data(0).unwrap();
    blocks.set_row_data(
        0,
        MarkdownBlock {
            marked: true,
            ..original.clone()
        },
    );
    poll_models();
    assert_eq!(tile.get_marked_count(), 1);
    assert_eq!(tile.get_capture_text(), "edited");
    let check_capture = |lines: &mut _| {
        for name in [
            "marked-count",
            "capture-block-index",
            "capture-text",
            "blocks",
        ] {
            let update = next(lines);
            assert_eq!(update["win"], tile_id.as_str());
            assert_eq!(update["name"], name);
        }
    };
    check_capture(&mut lines);
    // A follow-up appends a row, then changes just its text. Each poll
    // must send the updated blocks without clearing the editor in QML.
    let mut followup = MarkdownBlock {
        text: "First".into(),
        ..Default::default()
    };
    blocks.push(followup.clone());
    for text in ["First", "First reply"] {
        if followup.text != text {
            followup.text = text.into();
            blocks.set_row_data(1, followup.clone());
        }
        poll_models();
        let update = next(&mut lines);
        assert_eq!(update["t"], "prop");
        assert_eq!(update["win"], tile_id.as_str());
        assert_eq!(update["name"], "blocks");
        assert_eq!(update["value"][0]["marked"], true);
        assert_eq!(update["value"][1]["text"], text);
        assert_eq!(tile.get_capture_text(), "edited");
        assert_eq!(tile.get_marked_count(), 1);
    }
    tile.set_blocks(ModelRc::new(VecModel::from(vec![original, followup])));
    assert_eq!(tile.get_marked_count(), 0);
    assert_eq!(tile.get_capture_block_index(), -1);
    assert!(tile.get_capture_text().is_empty());
    check_capture(&mut lines);

    // A model replaced by QML must detach the old one and still report edits
    // made in Rust before the window is ever shown. The set itself is not echoed.
    let old_path = Rc::new(VecModel::from(vec![SharedString::from("old")]));
    tile.set_term_path(ModelRc::from(old_path.clone()));
    assert_eq!(next(&mut lines)["value"], json!(["old"]));
    dispatch(&json!({ "t": "set", "win": tile_id, "name": "term-path", "value": ["new"] }));
    old_path.push("stale".into());
    poll_models();
    tile.get_term_path().set_row_data(0, "edited".into());
    poll_models();
    let path = next(&mut lines);
    assert_eq!(path["name"], "term-path");
    assert_eq!(path["value"], json!(["edited"]));
    // Reconnect before the next batch. The snapshot consumes this dirty edit.
    tile.get_term_path().set_row_data(0, "reconnected".into());

    // A reconnecting shell receives the visible window and concealment state.
    conceal(true);
    assert_eq!(next(&mut lines), json!({"t": "conceal", "value": true}));
    dispatch(&json!({ "t": "hello" }));
    let mut snapshots = Vec::new();
    loop {
        let message = next(&mut lines);
        if message["t"] == "ready" {
            break;
        }
        snapshots.push(message);
    }
    let ask_state = snapshots
        .iter()
        .find(|m| m["win"] == id.as_str())
        .expect("ask snapshot");
    let tile_state = snapshots
        .iter()
        .find(|m| m["win"] == tile_id)
        .expect("tile snapshot");
    assert_eq!(tile_state["props"]["term-path"], json!(["reconnected"]));
    poll_models();
    assert_eq!(ask_state["visible"], true);
    assert_eq!(ask_state["props"]["query"], "typed");
    assert_eq!(
        snapshots.last().unwrap(),
        &json!({"t": "conceal", "value": true})
    );
    conceal(false);
    assert_eq!(next(&mut lines), json!({"t": "conceal", "value": false}));

    drop(tile);
    let closed = next(&mut lines);
    assert_eq!(
        (closed["t"].as_str(), closed["win"].as_str()),
        (Some("close"), Some(tile_id.as_str()))
    );

    // Replace the connection during a callback. Its reply belongs to the
    // first writer, and work from that connection still queued is obsolete.
    // A previous call can still hold the old writer when its next task runs.
    let previous = OUTBOX.lock().unwrap().sender.clone().unwrap();
    let origin = Arc::downgrade(&previous);
    let (replacement, incoming) = mpsc::channel();
    ask.on_submitted(move |_| {
        OUTBOX.lock().unwrap().sender = Some(Arc::new(replacement.clone()));
    });
    dispatch_from(
        &origin,
        &json!({ "t": "call", "win": id, "name": "submitted", "args": ["old"], "id": 1 }),
    );
    let reply = next(&mut lines);
    assert_eq!(reply["t"], "ret");
    assert_eq!(reply["id"], 1);
    assert!(matches!(
        incoming.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    dispatch_from(
        &origin,
        &json!({ "t": "set", "win": id, "name": "query", "value": "stale" }),
    );
    assert_eq!(ask.get_query(), "typed");
    let _ = std::fs::remove_dir_all(dir);
}
