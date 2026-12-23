use searchmate_core::drive::Helper;

#[test]
fn helper_without_admin_rights_reports_the_refusal_and_stays_usable() {
    let mut helper = Helper::start_unelevated(env!("CARGO_BIN_EXE_searchmate-explorer")).unwrap();
    for _ in 0..2 {
        match helper.index('C') {
            Err(e) => assert_eq!(e.raw_os_error(), Some(5), "{e}"),
            Ok(index) => assert!(index.entries.len() > 1000, "the test itself runs as admin"),
        }
    }
    assert!(helper.index('c').is_err(), "only capital drive letters are accepted");
}
