//! Mail Attach in Evolve Messenger (EVO-BUG-21153, ported from EvolveApp 2.4.32 tests/attach_acl.rs). The picker is opened in Rust; the remote page gets ONE
//! narrow command and no dialog or file-system permission, so a page can never ask the app to read a path of its choosing. std-only, like tests/acl.rs.
use std::fs;

#[test]
fn the_pick_command_is_registered_listed_granted_and_the_plugin_is_loaded() {
    let main = fs::read_to_string("src/main.rs").unwrap().replace("\r\n", "\n"); // a Windows checkout has CRLF
    assert!(main.contains("mod attach;"));
    assert!(main.contains("pick_attachment_files])"), "not in generate_handler!");
    assert!(main.contains("tauri_plugin_dialog::init()"), "dialog plugin not initialised");
    assert!(fs::read_to_string("build.rs").unwrap().contains("\"pick_attachment_files\""));
    assert!(fs::read_to_string("capabilities/default.json").unwrap().contains("\"allow-pick-attachment-files\""));
    assert!(fs::read_to_string("Cargo.toml").unwrap().contains("tauri-plugin-dialog"));
}

#[test]
fn the_page_gets_no_dialog_or_fs_permission_and_no_read_this_path_command() {
    let cap = fs::read_to_string("capabilities/default.json").unwrap();
    assert!(!cap.contains("dialog:") && !cap.contains("fs:"), "a page could open pickers or read files itself");
    let main = fs::read_to_string("src/main.rs").unwrap().replace("\r\n", "\n"); // a Windows checkout has CRLF
    let attach = fs::read_to_string("src/attach.rs").unwrap();
    assert!(!main.contains("read_picked_file") && !attach.contains("read_picked_file"), "a page-supplied path must never be read");
}

#[test]
fn the_command_is_origin_guarded_and_size_limited() {
    let main = fs::read_to_string("src/main.rs").unwrap().replace("\r\n", "\n"); // a Windows checkout has CRLF
    let i = main.find("async fn pick_attachment_files").unwrap();
    assert!(main[i..i + 700].contains("if !from_app(&webview) {"), "no origin guard (the refusal condition itself is pinned, so `if true` or a dropped `!` fails)");
    assert!(main[i..i + 700].contains("not allowed from this page"), "the refusal must return an error");
    let attach = fs::read_to_string("src/attach.rs").unwrap();
    assert!(attach.contains("MAX_FILE_BYTES") && attach.contains("MAX_TOTAL_BYTES"));
}

#[test]
fn the_origin_guard_runs_before_the_picker_opens() {
    let main = fs::read_to_string("src/main.rs").unwrap().replace("\r\n", "\n"); // a Windows checkout has CRLF
    let i = main.find("async fn pick_attachment_files").unwrap();
    let body = &main[i..i + main[i..].find("\n}\n").expect("end of pick_attachment_files")];
    let guard = body.find("if !from_app(&webview) {").expect("origin guard");
    let dialog = body.find("app.dialog()").expect("the picker is opened here");
    assert!(guard < dialog, "a page that is not the app's own must be refused BEFORE a file picker opens");
}

#[test]
fn from_app_refuses_when_the_page_address_cannot_be_read() {
    let main = fs::read_to_string("src/main.rs").unwrap().replace("\r\n", "\n"); // a Windows checkout has CRLF
    let i = main.find("fn from_app(webview: &tauri::Webview) -> bool {").expect("from_app");
    let body = &main[i..i + main[i..].find("\n}\n").expect("end of from_app")];
    assert!(body.contains("Ok(u) => guard::is_app_url(u.scheme(), u.host_str()),"), "only the app's own host may pass");
    assert!(body.contains("Err(_) => false,"), "an unreadable page address must be refused, never allowed (fail closed)");
    assert!(!body.contains("=> true"), "no branch of from_app may allow a caller outright");
}
