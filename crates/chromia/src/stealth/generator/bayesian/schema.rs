//! Recursive conditional probability tables and JSON wire-schema parsing
//! for [`super::BayesianNetwork`].

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::stealth::generator::bayesian::BayesianNode;
use crate::stealth::generator::GeneratorError;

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

    /// Validate that every leaf distribution contains only finite non-negative weights,
    /// has at least one entry, and has strictly positive total probability mass.
    pub fn validate(&self, node_name: &str) -> Result<(), GeneratorError> {
        match self {
            ConditionalTable::Distribution(dist) => {
                if dist.is_empty() {
                    return Err(GeneratorError::InvalidNetwork(format!(
                        "node '{node_name}' has an empty leaf distribution"
                    )));
                }
                let mut total_weight = 0.0_f64;
                for (val, &w) in dist {
                    if !w.is_finite() || w < 0.0 {
                        return Err(GeneratorError::InvalidNetwork(format!(
                            "node '{node_name}' has invalid weight {w} for value '{val}'"
                        )));
                    }
                    total_weight += w;
                }
                if !total_weight.is_finite() || total_weight <= 0.0 {
                    return Err(GeneratorError::InvalidNetwork(format!(
                        "node '{node_name}' has a leaf distribution with no positive probability weight"
                    )));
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
    let mut total_weight = 0.0_f64;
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
        total_weight += weight;
        dist.insert(k.clone(), weight);
    }
    if !total_weight.is_finite() || total_weight <= 0.0 {
        return Err(GeneratorError::InvalidNetwork(format!(
            "node '{node_name}': leaf distribution must contain at least one positive weight"
        )));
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

/// Deserialize a list of [`BayesianNode`] values from native or Apify/veilus JSON.
pub(super) fn parse_nodes_from_json_str(json: &str) -> Result<Vec<BayesianNode>, GeneratorError> {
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

    Ok(nodes)
}

/// Serialize a slice of [`BayesianNode`] values to the standard `{ "nodes": [...] }` JSON schema.
pub(super) fn serialize_nodes_to_json(nodes: &[BayesianNode]) -> Result<String, GeneratorError> {
    let wire = WireNetworkJson {
        nodes: nodes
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
