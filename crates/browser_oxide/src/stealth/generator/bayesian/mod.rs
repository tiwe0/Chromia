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

mod schema;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs;
use std::path::Path;

use rand::RngExt;
use rand_chacha::rand_core::SeedableRng;
use rand_chacha::ChaCha8Rng;

use crate::stealth::generator::GeneratorError;

pub use schema::ConditionalTable;

/// Maximum recursive backtrack steps allowed during constrained topological sampling.
/// Prevents worst-case exponential blowups on pathological user-supplied networks.
const MAX_BACKTRACK_STEPS: usize = 16_384;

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
        let nodes = schema::parse_nodes_from_json_str(json)?;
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
        schema::serialize_nodes_to_json(&self.nodes)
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
