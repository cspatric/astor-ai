//! The diagrams that a model writes in Mermaid, which the page draws. A few
//! lines of it take a small model seconds. The same picture in HTML takes
//! minutes.

/// How each kind of diagram begins, but for endings such as `-v2` and `-beta`.
const KINDS: [&str; 27] = [
    "flowchart",
    "graph",
    "sequenceDiagram",
    "classDiagram",
    "stateDiagram",
    "erDiagram",
    "mindmap",
    "timeline",
    "gantt",
    "pie",
    "journey",
    "gitGraph",
    "quadrantChart",
    "xychart",
    "kanban",
    "requirement",
    "requirementDiagram",
    "sankey",
    "block",
    "packet",
    "architecture",
    "radar",
    "treemap",
    "C4Context",
    "C4Container",
    "C4Component",
    "C4Deployment",
];

/// The diagram without the fence that some models put around it.
pub fn code(text: &str) -> &str {
    let text = text.trim();
    let Some(fenced) = text.strip_prefix("```") else { return text };
    let inside = fenced.split_once('\n').map_or("", |(_, inside)| inside);
    inside.trim_end().trim_end_matches('`').trim()
}

/// What to tell a model that has called for this diagram. Mistakes further on
/// are for the page to find, since it is the page that draws.
pub fn show(text: &str) -> Result<&'static str, &'static str> {
    if is_known(code(text)) {
        Ok("The user is looking at the diagram. Do not describe it or write it again. If there is nothing else to do, \
            end with one short sentence.")
    } else {
        Err("this is not a diagram in Mermaid, so nothing was drawn. The first line has to say its kind, such as \
             flowchart TD, sequenceDiagram, or classDiagram. Call the function again, or write an .svg file if the \
             user wants a picture of something.")
    }
}

fn is_known(code: &str) -> bool {
    // A title and settings may come first, between two lines of dashes.
    let after_settings = code.strip_prefix("---").and_then(|rest| rest.split_once("\n---")).map(|(_, rest)| rest);
    let mut lines = after_settings.unwrap_or(code).lines().map(str::trim);
    let first = lines.find(|line| !line.is_empty() && !line.starts_with("%%")).unwrap_or_default();
    let kind = first.split(|c: char| c.is_whitespace() || matches!(c, ';' | ':' | '-')).next().unwrap_or_default();
    KINDS.iter().any(|known| known.eq_ignore_ascii_case(kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_fence_is_not_part_of_the_diagram() {
        let diagram = "flowchart TD\n    A --> B";
        for text in [diagram, "```mermaid\nflowchart TD\n    A --> B\n```", "\n```\nflowchart TD\n    A --> B\n```\n"] {
            assert_eq!(code(text), diagram);
        }
        assert_eq!((code("```mermaid"), code("")), ("", ""));
    }

    #[test]
    fn only_a_diagram_is_shown() {
        for text in [
            "flowchart TD\n    A --> B",
            "graph LR; A --> B",
            "stateDiagram-v2\n    [*] --> Idle",
            "xychart-beta\n    bar [1, 2]",
            "pie title Pets\n    \"Dogs\" : 3",
            "---\ntitle: Login\n---\n\nSequenceDiagram\n    A->>B: hi",
            "%% the login\n%%{init: {}}%%\nflowchart TD\n    A --> B",
        ] {
            assert!(show(text).is_ok(), "{text}");
        }
        for text in [
            "digraph { a -> b }",
            "cat {\n  head \"Cat\"\n}",
            "@startuml\nA -> B\n@enduml",
            "+---+\n| A |\n+---+",
            "A --> B",
            "```\n```",
        ] {
            assert!(show(text).is_err_and(|reason| reason.contains("flowchart TD")), "{text}");
        }
    }
}
