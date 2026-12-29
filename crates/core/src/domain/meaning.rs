//! Comparing what texts mean, once a model has turned them into vectors.

/// How close two vectors of length 1 are: 1 for the same, and around 0 for texts
/// that have nothing to do with each other.
pub fn closeness(one: &[f32], other: &[f32]) -> f32 {
    one.iter().zip(other).map(|(a, b)| a * b).sum()
}
