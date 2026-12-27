//! Unit tests for the Bayesian Network engine and Apify/veilus JSON schema loader.

use super::*;

#[test]
fn parses_apify_deeper_skip_schema() {
    let json = r#"{
        "nodes": [
            {
                "name": "*DEVICE",
                "parentNames": [],
                "possibleValues": ["desktop", "mobile"],
                "conditionalProbabilities": { "desktop": 0.75, "mobile": 0.25 }
            },
            {
                "name": "*OPERATING_SYSTEM",
                "parentNames": ["*DEVICE"],
                "possibleValues": ["windows", "macos", "android"],
                "conditionalProbabilities": {
                    "deeper": {
                        "desktop": { "windows": 0.65, "macos": 0.35 },
                        "mobile": { "android": 1.0 }
                    },
                    "skip": { "windows": 0.5, "macos": 0.3, "android": 0.2 }
                }
            },
            {
                "name": "*BROWSER",
                "parentNames": ["*DEVICE", "*OPERATING_SYSTEM"],
                "possibleValues": ["chrome", "firefox"],
                "conditionalProbabilities": {
                    "deeper": {
                        "desktop": {
                            "deeper": {
                                "windows": { "chrome": 0.8, "firefox": 0.2 },
                                "macos": { "chrome": 0.7, "firefox": 0.3 }
                            },
                            "skip": { "chrome": 0.8, "firefox": 0.2 }
                        }
                    },
                    "skip": { "chrome": 1.0 }
                }
            }
        ]
    }"#;

    let net = BayesianNetwork::from_json_str(json).expect("valid Apify JSON");
    assert_eq!(
        net.topological_order(),
        vec!["*DEVICE", "*OPERATING_SYSTEM", "*BROWSER"]
    );

    // Constrain to mobile -> exercises outer `skip` on *BROWSER (always chrome).
    let mut constraints = BTreeMap::new();
    constraints.insert("*DEVICE".into(), vec!["mobile".into()]);
    let sample = net.sample(42, &constraints).expect("mobile sample");
    assert_eq!(sample.get("*DEVICE").map(String::as_str), Some("mobile"));
    assert_eq!(
        sample.get("*OPERATING_SYSTEM").map(String::as_str),
        Some("android")
    );
    assert_eq!(sample.get("*BROWSER").map(String::as_str), Some("chrome"));
}

#[test]
fn rejects_cycle_and_missing_parent() {
    let cyclic = r#"{
        "nodes": [
            { "name": "a", "parentNames": ["b"], "conditionalProbabilities": { "x": { "1": 1.0 } } },
            { "name": "b", "parentNames": ["a"], "conditionalProbabilities": { "1": { "x": 1.0 } } }
        ]
    }"#;
    assert!(BayesianNetwork::from_json_str(cyclic).is_err());

    let missing = r#"{
        "nodes": [
            { "name": "a", "parentNames": ["nonexistent"], "conditionalProbabilities": { "x": { "1": 1.0 } } }
        ]
    }"#;
    assert!(BayesianNetwork::from_json_str(missing).is_err());
}

#[test]
fn deterministic_sampling_and_backtracking() {
    let json = r#"{
        "nodes": [
            { "name": "device", "parentNames": [], "values": ["desktop", "mobile"], "conditionalProbabilities": { "desktop": 0.9, "mobile": 0.1 } },
            { "name": "os", "parentNames": ["device"], "values": ["windows", "ios"], "conditionalProbabilities": { "desktop": { "windows": 1.0 }, "mobile": { "ios": 1.0 } } }
        ]
    }"#;
    let net = BayesianNetwork::from_json_str(json).expect("net");

    // Constrain child `os = ios` without specifying parent `device`.
    let mut c = BTreeMap::new();
    c.insert("os".into(), vec!["ios".into()]);
    let s1 = net.sample(7, &c).expect("backtracks to mobile");
    let s2 = net.sample(7, &c).expect("deterministic");
    assert_eq!(s1, s2);
    assert_eq!(s1.get("device").map(String::as_str), Some("mobile"));
    assert_eq!(s1.get("os").map(String::as_str), Some("ios"));

    // Impossible constraint: desktop + ios.
    c.insert("device".into(), vec!["desktop".into()]);
    assert!(matches!(
        net.sample(7, &c),
        Err(GeneratorError::UnsatisfiableConstraints(_))
    ));
}

#[test]
fn rejects_all_zero_probability_leaf() {
    let all_zero_json = r#"{
        "nodes": [
            { "name": "os", "parentNames": [], "conditionalProbabilities": { "windows": 0.0, "macos": 0.0 } }
        ]
    }"#;
    assert!(matches!(
        BayesianNetwork::from_json_str(all_zero_json),
        Err(GeneratorError::InvalidNetwork(_))
    ));

    // Also rejected when constructing directly via `BayesianNetwork::new`.
    let mut dist = BTreeMap::new();
    dist.insert("windows".into(), 0.0);
    dist.insert("macos".into(), 0.0);
    let node = BayesianNode::root("os", dist);
    assert!(matches!(
        BayesianNetwork::new(vec![node]),
        Err(GeneratorError::InvalidNetwork(_))
    ));
}
