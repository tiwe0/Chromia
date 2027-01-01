use super::*;

#[test]
fn queries_without_end_take_no_stack() {
    let env = MediaEnv::from_profile(None);
    for level in ["not ", "(", "not (", "only not ("] {
        let query = format!("{}width{}", level.repeat(100_000), ")".repeat(100_000));
        let _ = eval_media_query_with_env(&env, &query);
    }
    assert!(!eval_media_query_with_env(
        &env,
        "not (not (not (width > 0px)))"
    ));
}
