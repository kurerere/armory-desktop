use super::{commands, script_body};
use serde_json::{json, Value};
use std::path::PathBuf;

fn describe_line(line: &str) -> Value {
    if line.len() > 80 {
        json!({"bytes": line.len()})
    } else {
        json!(line)
    }
}

#[test]
fn script_input_matches_the_original_line_selection() {
    let read = script_body(b"\xef\xbb\xbf   # kept\r\n  : kept  \r\n".to_vec()).unwrap();
    assert_eq!(
        commands(&read).collect::<Vec<_>>(),
        [(0, "\u{feff}   # kept\r"), (1, "  : kept  \r")]
    );
    assert_eq!(script_body(vec![0xff]).unwrap(), "\u{fffd}");
    let long = format!(": {}\n", "x".repeat(4097));
    assert_eq!(script_body(long.clone().into_bytes()).unwrap(), long);
    assert!(script_body(b" # comment\n\n".to_vec()).is_some());
    assert_eq!(script_body(b"  \n\t\n".to_vec()), None);
}

#[test]
#[ignore = "requires an external fixture with synthetic script bytes"]
fn shared_script_input_fixture() {
    let fixture = PathBuf::from(std::env::var_os("ARMORY_QA_SCRIPT_INPUT").unwrap());
    assert_eq!(
        fixture.file_name().and_then(|name| name.to_str()),
        Some("script-input-fixture.json")
    );
    assert!(std::fs::metadata(&fixture).unwrap().len() < 64 * 1024);
    let cases: Vec<(String, Vec<u8>)> =
        serde_json::from_slice(&std::fs::read(fixture).unwrap()).unwrap();
    let report: Vec<_> = cases.into_iter().map(|(name, bytes)| {
        match script_body(bytes) {
            Some(body) => json!({"case":name,"lines":commands(&body).map(|(_, line)| describe_line(line)).collect::<Vec<_>>()}),
            None => json!({"case":name,"lines":[]}),
        }
    }).collect();
    println!(
        "ARMORY_HOOK_INPUT {}",
        serde_json::to_string(&report).unwrap()
    );
}
