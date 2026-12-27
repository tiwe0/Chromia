//! Deterministic-seedable Bayesian Network engine for browser fingerprint generation.
//!
//! Supports both native Bayesian CPT JSON definitions and external
//! Apify / `veilus/fingerprint-generator` (`header-network` / `fingerprint-network`)
//! JSON schemas using `nodes`, `parentNames`, `possibleValues` (or `values`), and
//! nested `conditionalProbabilities` (including Apify's `deeper` / `skip` tree format).
//!
//! Sampling proceeds in deterministic topological order using [`ChaCha8Rng`],
//! with constraint-aware backtracking so low-probability constrained slices resolve
//! deterministically without rejection-sampling timeouts, while genuinely impossible
//! constraint combinations fail fast with [`GeneratorError::UnsatisfiableConstraints`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;

use rand::RngExt;
use rand_chacha::rand_core::SeedableRng;
use rand_chacha::ChaCha8Rng;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::stealth::generator::GeneratorError;

/// Maximum recursive backtrack steps allowed during constrained topological sampling.
/// Prevents worst-case exponential blowups on pathological user-supplied networks.
const MAX_BACKTRACK_STEPS: usize = 16_384;

/// A recursive conditional probability table for a single [`BayesianNode`].
#[derive(Debug, Clone, PartialEq)]
pub enum ConditionalTable {
    /// Leaf probability distribution mapping each possible node value to a non-negative weight.
    Distribution(BTreeMap<String, f64>),
    /// Branching level keyed by the corresponding parent node's sampled value,
    /// with an optional fallback (`skip` / `*` / `_default`) used when a parent
    /// value is absent from `branches`.
    Branch {
        branches: BTreeMap<String, ConditionalTable>,
        skip: Option<Box<ConditionalTable>>,
    },
}

impl ConditionalTable {
    /// Look up the conditional leaf distribution given the parent values in
    /// `parent_names` order.
    pub fn lookup(&self, parent_values: &[&str]) -> Option<&BTreeMap<String, f64>> {
        match self {
            ConditionalTable::Distribution(dist) => Some(dist),
            ConditionalTable::Branch { branches, skip } => {
                if let Some((&head, tail)) = parent_values.split_first() {
                    if let Some(child) = branches.get(head) {
                        if let Some(found) = child.lookup(tail) {
                            return Some(found);
                        }
                    }
                    if let Some(fallback) = skip {
                        return fallback.lookup(tail);
                    }
                    None
                } else {
                    skip.as_deref().and_then(|s| s.lookup(&[]))
                }
            }
        }
    }

    /// Collect all distinct leaf outcome value names referenced anywhere in this table.
    pub fn collect_leaf_values(&self, out: &mut BTreeSet<String>) {
        match self {
            ConditionalTable::Distribution(dist) => {
                for key in dist.keys() {
                    out.insert(key.clone());
                }
            }
            ConditionalTable::Branch { branches, skip } => {
                for child in branches.values() {
                    child.collect_leaf_values(out);
                }
                if let Some(fallback) = skip {
                    fallback.collect_leaf_values(out);
                }
            }
        }
    }

    /// Validate that every leaf distribution contains only finite non-negative weights
    /// and has at least one entry.
    pub fn validate(&self, node_name: &str) -> Result<(), GeneratorError> {
        match self {
            ConditionalTable::Distribution(dist) => {
                if dist.is_empty() {
                    return Err(GeneratorError::InvalidNetwork(format!(
                        "node '{node_name}' has an empty leaf distribution"
                    )));
                }
                for (val, &w) in dist {
                    if !w.is_finite() || w < 0.0 {
                        return Err(GeneratorError::InvalidNetwork(format!(
                            "node '{node_name}' has invalid weight {w} for value '{val}'"
                        )));
                    }
                }
                Ok(())
            }
            ConditionalTable::Branch { branches, skip } => {
                if branches.is_empty() && skip.is_none() {
                    return Err(GeneratorError::InvalidNetwork(format!(
                        "node '{node_name}' has an empty conditional branch"
                    )));
                }
                for child in branches.values() {
                    child.validate(node_name)?;
                }
                if let Some(fallback) = skip {
                    fallback.validate(node_name)?;
                }
                Ok(())
            }
        }
    }

    /// Parse a JSON value into a [`ConditionalTable`].
    ///
    /// Supports both direct nested maps (`{ parent_val: { ... } }`) and
    /// Apify / `veilus/fingerprint-generator` `{ "deeper": { ... }, "skip": { ... } }`
    /// trees at arbitrary parent depth.
    pub fn from_json_value(
        value: &Value,
        depth: usize,
        node_name: &str,
    ) -> Result<Self, GeneratorError> {
        let map = value.as_object().ok_or_else(|| {
            GeneratorError::InvalidNetwork(format!(
                "node '{node_name}': conditionalProbabilities must be a JSON object"
            ))
        })?;

        if depth == 0 {
            if map.len() == 1 {
                if let Some(skip_obj) = map.get("skip").and_then(Value::as_object) {
                    return parse_distribution(skip_obj, node_name);
                }
            }
            return parse_distribution(map, node_name);
        }

        // Unconditional flat distribution even when parentNames is non-empty.
        if is_numeric_object(map) {
            return parse_distribution(map, node_name);
        }

        // Apify / veilus `{ "deeper": { ... }, "skip": { ... } }` format.
        let is_apify_wrapper =
            map.contains_key("deeper") || (map.len() == 1 && map.contains_key("skip"));

        if is_apify_wrapper {
            let mut branches = BTreeMap::new();
            if let Some(deeper_val) = map.get("deeper") {
                let deeper_map = deeper_val.as_object().ok_or_else(|| {
                    GeneratorError::InvalidNetwork(format!(
                        "node '{node_name}': 'deeper' must be a JSON object"
                    ))
                })?;
                for (parent_val, sub_val) in deeper_map {
                    let sub_table = Self::from_json_value(sub_val, depth - 1, node_name)?;
                    branches.insert(parent_val.clone(), sub_table);
                }
            }

            let skip = match map.get("skip") {
                Some(skip_val) => Some(Box::new(parse_skip_value(skip_val, depth - 1, node_name)?)),
                None => None,
            };

            return Ok(ConditionalTable::Branch { branches, skip });
        }

        // Native direct nested map: `{ parent_val: ..., "*": ... }`.
        let mut branches = BTreeMap::new();
        let mut skip: Option<Box<ConditionalTable>> = None;

        for (key, sub_val) in map {
            if key == "skip" || key == "*" || key == "_default" {
                skip = Some(Box::new(parse_skip_value(sub_val, depth - 1, node_name)?));
            } else {
                let sub_table = Self::from_json_value(sub_val, depth - 1, node_name)?;
                branches.insert(key.clone(), sub_table);
            }
        }

        Ok(ConditionalTable::Branch { branches, skip })
    }

    /// Convert this table back to JSON in Apify/native-compatible form.
    pub fn to_json_value(&self) -> Value {
        match self {
            ConditionalTable::Distribution(dist) => {
                let mut obj = Map::new();
                for (k, &v) in dist {
                    obj.insert(k.clone(), Value::from(v));
                }
                Value::Object(obj)
            }
            ConditionalTable::Branch { branches, skip } => {
                if let Some(fallback) = skip {
                    let mut deeper = Map::new();
                    for (k, child) in branches {
                        deeper.insert(k.clone(), child.to_json_value());
                    }
                    let mut wrapper = Map::new();
                    wrapper.insert("deeper".to_string(), Value::Object(deeper));
                    wrapper.insert("skip".to_string(), fallback.to_json_value());
                    Value::Object(wrapper)
                } else {
                    let mut obj = Map::new();
                    for (k, child) in branches {
                        obj.insert(k.clone(), child.to_json_value());
                    }
                    Value::Object(obj)
                }
            }
        }
    }
}

fn is_numeric_object(map: &Map<String, Value>) -> bool {
    !map.is_empty() && map.values().all(Value::is_number)
}

fn parse_distribution(
    map: &Map<String, Value>,
    node_name: &str,
) -> Result<ConditionalTable, GeneratorError> {
    if map.is_empty() {
        return Err(GeneratorError::InvalidNetwork(format!(
            "node '{node_name}': leaf probability map is empty"
        )));
    }
    let mut dist = BTreeMap::new();
    for (k, v) in map {
        let weight = v.as_f64().ok_or_else(|| {
            GeneratorError::InvalidNetwork(format!(
                "node '{node_name}': expected numeric probability for value '{k}', got {v}"
            ))
        })?;
        if !weight.is_finite() || weight < 0.0 {
            return Err(GeneratorError::InvalidNetwork(format!(
                "node '{node_name}': probability for '{k}' must be finite and >= 0 (got {weight})"
            )));
        }
        dist.insert(k.clone(), weight);
    }
    Ok(ConditionalTable::Distribution(dist))
}

fn parse_skip_value(
    value: &Value,
    remaining_depth: usize,
    node_name: &str,
) -> Result<ConditionalTable, GeneratorError> {
    let map = value.as_object().ok_or_else(|| {
        GeneratorError::InvalidNetwork(format!(
            "node '{node_name}': 'skip' fallback must be a JSON object"
        ))
    })?;
    if is_numeric_object(map) {
        parse_distribution(map, node_name)
    } else {
        ConditionalTable::from_json_value(value, remaining_depth, node_name)
    }
}

/// A single random variable (node) inside a [`BayesianNetwork`].
#[derive(Debug, Clone, PartialEq)]
pub struct BayesianNode {
    /// Unique variable name (e.g. `"os"`, `"browser"`, `"*OPERATING_SYSTEM"`).
    pub name: String,
    /// Ordered parent variable names that condition this node's CPT.
    pub parent_names: Vec<String>,
    /// Exhaustive list of possible discrete values this node can emit.
    pub possible_values: Vec<String>,
    /// Conditional probability table conditioned on `parent_names`.
    pub conditional_probabilities: ConditionalTable,
}

impl BayesianNode {
    /// Construct a root node (no parents) from an unweighted or normalized distribution.
    pub fn root(name: impl Into<String>, distribution: BTreeMap<String, f64>) -> Self {
        let possible_values = distribution.keys().cloned().collect();
        Self {
            name: name.into(),
            parent_names: Vec::new(),
            possible_values,
            conditional_probabilities: ConditionalTable::Distribution(distribution),
        }
    }

    /// Construct a conditional node with explicit parent names and CPT.
    pub fn conditional(
        name: impl Into<String>,
        parent_names: Vec<String>,
        table: ConditionalTable,
    ) -> Self {
        let mut leaves = BTreeSet::new();
        table.collect_leaf_values(&mut leaves);
        Self {
            name: name.into(),
            parent_names,
            possible_values: leaves.into_iter().collect(),
            conditional_probabilities: table,
        }
    }

    /// Look up the conditional distribution for this node given current sampled values.
    pub fn distribution_for(
        &self,
        assigned: &BTreeMap<String, String>,
    ) -> Option<&BTreeMap<String, f64>> {
        let parent_vals: Vec<&str> = self
            .parent_names
            .iter()
            .filter_map(|p| assigned.get(p).map(String::as_str))
            .collect();
        if parent_vals.len() != self.parent_names.len() {
            return None;
        }
        self.conditional_probabilities.lookup(&parent_vals)
    }
}

/// Raw deserialization wire format accepting both native and Apify/veilus schemas.
#[derive(Debug, Deserialize)]
struct RawNetworkJson {
    nodes: Vec<RawNodeJson>,
}

#[derive(Debug, Deserialize)]
struct RawNodeJson {
    name: String,
    #[serde(default, rename = "parentNames", alias = "parent_names")]
    parent_names: Vec<String>,
    #[serde(
        default,
        rename = "possibleValues",
        alias = "values",
        alias = "possible_values"
    )]
    possible_values: Vec<String>,
    #[serde(
        rename = "conditionalProbabilities",
        alias = "conditional_probabilities"
    )]
    conditional_probabilities: Value,
}

#[derive(Debug, Serialize)]
struct WireNetworkJson {
    nodes: Vec<WireNodeJson>,
}

#[derive(Debug, Serialize)]
struct WireNodeJson {
    name: String,
    #[serde(rename = "parentNames")]
    parent_names: Vec<String>,
    #[serde(rename = "possibleValues")]
    possible_values: Vec<String>,
    #[serde(rename = "conditionalProbabilities")]
    conditional_probabilities: Value,
}

/// A directed acyclic graph (DAG) of discrete random variables with conditional
/// probability tables, supporting deterministic topological sampling and constraint
/// filtering.
#[derive(Debug, Clone, PartialEq)]
pub struct BayesianNetwork {
    nodes: Vec<BayesianNode>,
    index_by_name: HashMap<String, usize>,
    topo_order: Vec<usize>,
}

impl BayesianNetwork {
    /// Build and validate a [`BayesianNetwork`] from a list of nodes.
    ///
    /// Checks for duplicate node names, missing parent references, cycles, and
    /// malformed probability tables, then computes a deterministic topological order.
    pub fn new(nodes: Vec<BayesianNode>) -> Result<Self, GeneratorError> {
        if nodes.is_empty() {
            return Err(GeneratorError::InvalidNetwork(
                "Bayesian network contains no nodes".into(),
            ));
        }

        let mut index_by_name = HashMap::with_capacity(nodes.len());
        for (idx, node) in nodes.iter().enumerate() {
            if node.name.trim().is_empty() {
                return Err(GeneratorError::InvalidNetwork(
                    "Bayesian node name cannot be empty".into(),
                ));
            }
            if index_by_name.insert(node.name.clone(), idx).is_some() {
                return Err(GeneratorError::InvalidNetwork(format!(
                    "duplicate node name '{}'",
                    node.name
                )));
            }
            node.conditional_probabilities.validate(&node.name)?;
        }

        // Build adjacency list & in-degrees for Kahn's topological sort.
        let mut in_degree = vec![0usize; nodes.len()];
        let mut children: Vec<Vec<usize>> = vec![Vec::new(); nodes.len()];

        for (idx, node) in nodes.iter().enumerate() {
            let mut seen_parents = HashSet::new();
            for parent_name in &node.parent_names {
                if !seen_parents.insert(parent_name.as_str()) {
                    return Err(GeneratorError::InvalidNetwork(format!(
                        "node '{}' lists duplicate parent '{}'",
                        node.name, parent_name
                    )));
                }
                let &parent_idx = index_by_name.get(parent_name).ok_or_else(|| {
                    GeneratorError::InvalidNetwork(format!(
                        "node '{}' references unknown parent '{}'",
                        node.name, parent_name
                    ))
                })?;
                if parent_idx == idx {
                    return Err(GeneratorError::InvalidNetwork(format!(
                        "node '{}' cannot be its own parent",
                        node.name
                    )));
                }
                children[parent_idx].push(idx);
                in_degree[idx] += 1;
            }
        }

        // Deterministic Kahn's algorithm: maintain insertion-order priority via BTreeSet.
        let mut ready: BTreeSet<usize> = BTreeSet::new();
        for (idx, &deg) in in_degree.iter().enumerate() {
            if deg == 0 {
                ready.insert(idx);
            }
        }

        let mut topo_order = Vec::with_capacity(nodes.len());
        while let Some(curr) = ready.pop_first() {
            topo_order.push(curr);
            for &child_idx in &children[curr] {
                in_degree[child_idx] -= 1;
                if in_degree[child_idx] == 0 {
                    ready.insert(child_idx);
                }
            }
        }

        if topo_order.len() != nodes.len() {
            return Err(GeneratorError::InvalidNetwork(
                "Bayesian network contains a dependency cycle".into(),
            ));
        }

        Ok(Self {
            nodes,
            index_by_name,
            topo_order,
        })
    }

    /// Parse a Bayesian network from a JSON string.
    ///
    /// Compatible with both native CPT JSON and Apify / `veilus/fingerprint-generator`
    /// `header-network` / `fingerprint-network` JSON definitions.
    pub fn from_json_str(json: &str) -> Result<Self, GeneratorError> {
        let raw: RawNetworkJson = serde_json::from_str(json)?;
        let mut nodes = Vec::with_capacity(raw.nodes.len());

        for raw_node in raw.nodes {
            let table = ConditionalTable::from_json_value(
                &raw_node.conditional_probabilities,
                raw_node.parent_names.len(),
                &raw_node.name,
            )?;
            let possible_values = if raw_node.possible_values.is_empty() {
                let mut leaves = BTreeSet::new();
                table.collect_leaf_values(&mut leaves);
                leaves.into_iter().collect()
            } else {
                raw_node.possible_values
            };

            nodes.push(BayesianNode {
                name: raw_node.name,
                parent_names: raw_node.parent_names,
                possible_values,
                conditional_probabilities: table,
            });
        }

        Self::new(nodes)
    }

    /// Load a Bayesian network from a JSON file on disk.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, GeneratorError> {
        let content = fs::read_to_string(path)?;
        Self::from_json_str(&content)
    }

    /// Serialize this Bayesian network to a JSON string using the standard
    /// `{ "nodes": [...] }` schema.
    pub fn to_json_string(&self) -> Result<String, GeneratorError> {
        let wire = WireNetworkJson {
            nodes: self
                .nodes
                .iter()
                .map(|n| WireNodeJson {
                    name: n.name.clone(),
                    parent_names: n.parent_names.clone(),
                    possible_values: n.possible_values.clone(),
                    conditional_probabilities: n.conditional_probabilities.to_json_value(),
                })
                .collect(),
        };
        Ok(serde_json::to_string_pretty(&wire)?)
    }

    /// Return all nodes in topological sampling order.
    pub fn topological_nodes(&self) -> Vec<&BayesianNode> {
        self.topo_order.iter().map(|&i| &self.nodes[i]).collect()
    }

    /// Return the topological order of node names.
    pub fn topological_order(&self) -> Vec<&str> {
        self.topo_order
            .iter()
            .map(|&i| self.nodes[i].name.as_str())
            .collect()
    }

    /// Look up a node by its exact name.
    pub fn node(&self, name: &str) -> Option<&BayesianNode> {
        self.index_by_name.get(name).map(|&i| &self.nodes[i])
    }

    /// Number of nodes in the network.
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Returns `true` if the network contains zero nodes.
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// Deterministically sample a full assignment for all nodes using `seed` and
    /// optional per-node value constraints.
    ///
    /// Each entry in `constraints` maps a node name to the non-empty set of allowed
    /// values for that node. If a node is not present in `constraints`, all values
    /// with positive conditional probability are eligible.
    pub fn sample(
        &self,
        seed: u64,
        constraints: &BTreeMap<String, Vec<String>>,
    ) -> Result<BTreeMap<String, String>, GeneratorError> {
        let mut rng = ChaCha8Rng::seed_from_u64(seed);
        self.sample_with_rng(&mut rng, constraints)
    }

    /// Sample a full assignment using a caller-supplied [`ChaCha8Rng`].
    pub fn sample_with_rng(
        &self,
        rng: &mut ChaCha8Rng,
        constraints: &BTreeMap<String, Vec<String>>,
    ) -> Result<BTreeMap<String, String>, GeneratorError> {
        // Validate that every constrained node exists and has a non-empty allowlist.
        let mut constraint_sets: HashMap<usize, HashSet<&str>> = HashMap::new();
        for (node_name, allowed) in constraints {
            let Some(&idx) = self.index_by_name.get(node_name) else {
                return Err(GeneratorError::UnsatisfiableConstraints(format!(
                    "constraint references unknown node '{node_name}'"
                )));
            };
            if allowed.is_empty() {
                return Err(GeneratorError::UnsatisfiableConstraints(format!(
                    "constraint for node '{node_name}' has an empty allowed set"
                )));
            }
            let set: HashSet<&str> = allowed.iter().map(String::as_str).collect();
            constraint_sets.insert(idx, set);
        }

        let mut assigned = BTreeMap::new();
        let mut steps = 0usize;

        if self.sample_dfs(0, &constraint_sets, &mut assigned, rng, &mut steps) {
            Ok(assigned)
        } else {
            Err(GeneratorError::UnsatisfiableConstraints(format!(
                "no consistent assignment satisfies constraints {constraints:?}"
            )))
        }
    }

    fn sample_dfs(
        &self,
        depth: usize,
        constraints: &HashMap<usize, HashSet<&str>>,
        assigned: &mut BTreeMap<String, String>,
        rng: &mut ChaCha8Rng,
        steps: &mut usize,
    ) -> bool {
        if depth == self.topo_order.len() {
            return true;
        }
        if *steps >= MAX_BACKTRACK_STEPS {
            return false;
        }
        *steps += 1;

        let node_idx = self.topo_order[depth];
        let node = &self.nodes[node_idx];

        let Some(dist) = node.distribution_for(assigned) else {
            return false;
        };

        // Collect all eligible (value, weight) pairs with weight > 0.
        let allowed = constraints.get(&node_idx);
        let mut candidates: Vec<(&str, f64)> = dist
            .iter()
            .filter_map(|(val, &weight)| {
                if weight <= 0.0 || !weight.is_finite() {
                    return None;
                }
                if let Some(allowed_set) = allowed {
                    if !allowed_set.contains(val.as_str()) {
                        return None;
                    }
                }
                Some((val.as_str(), weight))
            })
            .collect();

        // Weighted sampling without replacement across candidates, backtracking
        // if a chosen branch cannot satisfy downstream constraints.
        while !candidates.is_empty() {
            let pick_idx = weighted_pick_index(&candidates, rng);
            let (chosen_val, _) = candidates.remove(pick_idx);

            assigned.insert(node.name.clone(), chosen_val.to_string());
            if self.sample_dfs(depth + 1, constraints, assigned, rng, steps) {
                return true;
            }
            assigned.remove(&node.name);
        }

        false
    }
}

/// Pick an index from `candidates` proportional to their positive weights.
fn weighted_pick_index(candidates: &[(&str, f64)], rng: &mut ChaCha8Rng) -> usize {
    if candidates.len() <= 1 {
        return 0;
    }
    let total: f64 = candidates.iter().map(|(_, w)| *w).sum();
    if !total.is_finite() || total <= 0.0 {
        return 0;
    }
    let target = rng.random::<f64>() * total;
    let mut cumulative = 0.0;
    for (idx, (_, weight)) in candidates.iter().enumerate() {
        cumulative += *weight;
        if target < cumulative {
            return idx;
        }
    }
    candidates.len() - 1
}

#[cfg(test)]
mod tests {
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
}
