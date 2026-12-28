use std::sync::Arc;

use astor_speech::language::{English, Languages};

fn main() -> anyhow::Result<()> {
    astor_speech::run(Languages::new(vec![Arc::new(English)]))
}
