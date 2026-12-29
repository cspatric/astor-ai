//! Comparing what texts mean, once a model has turned them into vectors.

/// What a text means to a model. It says nothing to any other.
#[derive(Debug, Clone, PartialEq)]
pub struct Meaning {
    pub model: String,
    /// Of length 1.
    pub vector: Vec<f32>,
}

/// How close two vectors of length 1 are: 1 for the same, and around 0 for texts
/// that have nothing to do with each other.
pub fn closeness(one: &[f32], other: &[f32]) -> f32 {
    one.iter().zip(other).map(|(a, b)| a * b).sum()
}
