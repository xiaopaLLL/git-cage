pub fn shell_cmd<'a>(unix: &'a str, windows: &'a str) -> (&'static str, Vec<&'a str>) {
    if cfg!(windows) {
        ("cmd", vec!["/d", "/v:on", "/c", windows])
    } else {
        ("sh", vec!["-c", unix])
    }
}
