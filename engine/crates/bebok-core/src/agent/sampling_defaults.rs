use bebok_llm::Sampling;

/// Default sampling params for an agent type.
pub fn default_sampling(agent_name: &str) -> Sampling {
    match agent_name {
        "code" | "debug" => Sampling {
            temperature: Some(0.2),
            ..Sampling::default()
        },
        "ask" | "plan" => Sampling {
            temperature: Some(0.4),
            ..Sampling::default()
        },
        "orchestrator" => Sampling {
            temperature: Some(0.7),
            ..Sampling::default()
        },
        _ => Sampling::default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_merge_wins_per_field() {
        let base = default_sampling("code");
        let over = Sampling {
            temperature: Some(0.9),
            ..Sampling::default()
        };
        let merged = base.merge(over);
        assert_eq!(merged.temperature, Some(0.9));
    }
}
