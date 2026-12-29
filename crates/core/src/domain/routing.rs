//! Who answers, when the user leaves the choice to Astor.
//!
//! Each model is better than the others at something. Many messages show what they
//! ask for, such as one that names a file with a program in it. For the rest, a
//! small model compares what they mean with examples. None of the large ones is
//! asked, since that would take longer than many answers.

use std::{borrow::Cow, sync::LazyLock};

use regex::Regex;

use crate::domain::{
    meaning::closeness,
    message::{Block, visible_text},
    model::Model,
    settings::Roles,
};

/// What a message asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Skill {
    /// To program, or to work in the folder.
    Code,
    /// To keep computers and accounts safe, or to learn how that is done.
    Security,
    /// To look at a picture.
    Sight,
    /// To talk about anything else.
    Talk,
}

/// What the small model is told that the examples are for.
pub const TASK: &str =
    "Classify what a message to an assistant is about: programming, computer security, or anything else";

/// What people ask for. In one language, because the small model knows what a text
/// means in any of them.
pub const EXAMPLES: [(Skill, &[&str]); 5] = [
    (
        Skill::Code,
        &[
            "Write a function that sorts a list of names",
            "Fix the error in this script",
            "Create a web page for a bakery",
            "Why does my program crash when it starts?",
            "Add a dark mode to the site",
            "Refactor this file and write tests for it",
            "Make a script that renames my photos by date",
            "Set up a Docker container with a database",
            "Build an app to keep track of my expenses",
            "Change the color of the button in the header",
            "Write a query that lists the customers without orders",
            "Commit these changes and open a pull request",
            "Make a simple game that runs in the browser",
            "What is in this folder? Explain how the project works",
            "Install the dependencies and run the project",
            "Convert this spreadsheet to JSON",
            "Rename the files in the folder and delete the empty ones",
            "Create a dashboard with charts",
            "Add a chart with the sales to the page",
            "Put a diagram of the architecture in the documentation of the project",
            "Turn this design into a component",
            // These have a lot in common with a request for a picture.
            "Make a page about an animal, in a single HTML file",
            "Change the background of the site to another color",
            "Make a site about music",
            "Make a card game for two players",
        ],
    ),
    (
        Skill::Security,
        &[
            "Look for vulnerabilities in this code",
            "How do I protect my server from attacks?",
            "Explain what an SQL injection is and how to prevent it",
            "What does this CVE mean, and am I affected?",
            "Help me with a capture the flag challenge",
            "How do I set up a firewall?",
            "Is this e-mail a phishing attempt?",
            "Analyze these logs for signs of an intrusion",
            "How does a penetration test work?",
            "Scan the ports of my own network",
            "Which encryption should I use to store passwords?",
            "How do I make my Wi-Fi network safer?",
            "Explain how this malware works",
            "Review the permissions and the authentication of this API for security problems",
            "What is the OWASP Top 10?",
            "My account was hacked. What should I do?",
        ],
    ),
    (
        Skill::Talk,
        &[
            "Hi, how are you?",
            "Thank you, that is all",
            "What is the capital of Australia?",
            "Tell me a joke",
            "What should I cook for dinner tonight?",
            "Translate this sentence to French",
            "Write an e-mail to my boss asking for a day off",
            "Summarize this text",
            "What do you think of this movie?",
            "Explain photosynthesis to a child",
            "Who won the election?",
            "How is the weather going to be tomorrow?",
            "I feel sad today",
            "Help me plan a trip to Japan",
            "What is the difference between a virus and a bacterium?",
            "How much is 15% of 230?",
            "Give me ideas for a birthday present",
            "What is artificial intelligence?",
            "How do I train for a marathon?",
            "Write a poem about the sea",
            "What are you able to do?",
            "What does this word mean?",
            // Facts about programs. There is no work on one in them.
            "What is the latest version of Ruby?",
            "What is new in the latest release of Android?",
            "Which programming language should I learn first?",
            "How much does a programmer earn?",
            "Which editor is better, Emacs or Sublime Text?",
            "When was Linux created, and by whom?",
            "What is MySQL, and who owns it?",
        ],
    ),
    // They look like programming, but any model draws them well. What counts is
    // not to wait, as in a conversation.
    (
        Skill::Talk,
        &[
            "Draw a diagram of the login flow",
            "Draw a flowchart that explains how a loop works",
            "Make a sequence diagram of an online order",
            "Show me a mind map about the water cycle",
        ],
    ),
    // Another model paints it. All that is left to do is to say what, which is
    // best left to who sees the picture that is to change.
    (
        Skill::Talk,
        &[
            "Paint a picture of a castle by the sea",
            "Draw an astronaut riding a bicycle",
            "Make the sky in this picture darker",
            "Turn this photo into a watercolor",
        ],
    ),
];

/// Words that are the same in every language, or nearly, and that nobody needs only
/// to program. Those that also come up in a web page, such as `csrf`, are not here.
static SECURITY: LazyLock<Regex> = LazyLock::new(|| {
    let words = "cves?|ctf|kali linux|malware|metasploit|nmap|owasp|pentest\\w*|phishing|ransomware|wireshark";
    Regex::new(&format!(r"(?i)\b(?:{words})\b")).expect("valid pattern")
});

/// A file with a program in it, some of the program itself, or a folder that the
/// user chose in the page.
static CODE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"```|[\w-]{{2,}}\.(?:{KINDS})\b|(?:^|\s)@[\w.-]+/")).expect("valid pattern"));
static NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(&format!(r"@?[\w./-]*[\w-]{{2,}}\.(?:{KINDS})\b")).expect("valid pattern"));
const KINDS: &str = "bat|c|cc|cpp|cs|css|dart|env|go|h|hpp|html|ini|ipynb|java|jsx?|json|kts?|lua|mjs|php|ps1|py|rb|rs|sass|scala|scss|sh|sql|svelte|swift|toml|tsx?|vue|xml|ya?ml|zig";

/// They have dots and slashes too, and say nothing about programming: addresses,
/// and what is called like a file without being one, as in "when did Node.js come out?".
static NOT_FILES: LazyLock<Regex> = LazyLock::new(|| {
    let names = "alpine|angular|babylon|backbone|chart|d3|day|discord|electron|ember|express|moment|nest|next|node|nuxt|p5|phaser|react|socket|solid|three|vue";
    Regex::new(&format!(r#"https?://\S+|(?i:(?:^|[\s("'“])(?:{names})\.js\b)"#)).expect("valid pattern")
});

/// What people say of an answer, or to have more of it. It does not tell who is
/// the best to ask. Some requests for work are as short, such as "run the tests",
/// so these only count when there was an answer.
pub const REPLIES: &[&str] = &[
    "Great, thank you!",
    "Perfect, I love it",
    "Yes, go ahead",
    "OK",
    "Not like that. Try again",
    "Tell me more about it",
];

/// What a conversation is about already, going by who answered last. Another model
/// would take a minute to load, and to read again what was said. So whoever began
/// to program goes on, even if the next message is only a word of thanks.
pub fn ongoing(last: &Model, roles: &Roles) -> Option<Skill> {
    let has = |role: &Option<String>| role.as_ref() == Some(&last.id);
    if has(&roles.talk) {
        // The one that talks about anything says nothing about what comes next.
        None
    } else if has(&roles.security) {
        Some(Skill::Security)
    } else if last.codes || has(&roles.code) {
        Some(Skill::Code)
    } else {
        None
    }
}

/// Whether a kind of work goes to a model like this one.
pub fn suits(model: &Model, skill: Skill, roles: &Roles) -> bool {
    match skill {
        Skill::Sight => model.sees && ongoing(model, roles).is_none(),
        skill => ongoing(model, roles).unwrap_or(Skill::Talk) == skill,
    }
}

/// What a message plainly asks for, in a conversation that is about something, or
/// about nothing in particular yet.
pub fn shown(content: &[Block], ongoing: Option<Skill>) -> Option<Skill> {
    let text = visible_text(content);
    let text = NOT_FILES.replace_all(&text, " ");
    let is_code = |block: &Block| matches!(block, Block::Attachment { name, .. } if CODE.is_match(name));
    if ongoing == Some(Skill::Security) || SECURITY.is_match(&text) {
        Some(Skill::Security)
    } else if ongoing.is_some() || CODE.is_match(&text) || content.iter().any(is_code) {
        Some(Skill::Code)
    } else {
        None
    }
}

/// Without what the programs are called, which can sound like anything else: there
/// is nothing about security in `insurance.py`.
pub fn unnamed(text: &str) -> Cow<'_, str> {
    NAME.replace_all(text, "file")
}

/// What a message is about, going by the examples that are closest to it.
pub fn sorted(message: &[f32], examples: &[(Skill, Vec<Vec<f32>>)]) -> Skill {
    /// With only one, an odd example would decide.
    const CLOSEST: usize = 3;
    let likeness = |group: &[Vec<f32>]| {
        let mut alike: Vec<f32> = group.iter().map(|example| closeness(message, example)).collect();
        alike.sort_by(|one, other| other.total_cmp(one));
        alike.iter().take(CLOSEST).sum::<f32>()
    };
    let groups = examples.iter().map(|(skill, group)| (likeness(group), *skill));
    groups.max_by(|(one, _), (other, _)| one.total_cmp(other)).map_or(Skill::Talk, |(_, skill)| skill)
}

/// Who can do it, the most fitting first. The one that the user chose for it goes
/// before all others. Without a choice, nothing leaves this computer.
pub fn candidates(skill: Skill, roles: &Roles, installed: Vec<Model>) -> Vec<Model> {
    /// In bytes. Smaller ones than this answer fast, and often wrong.
    const TOO_SMALL: u64 = 3_000_000_000;
    let chosen = match skill {
        Skill::Code => &roles.code,
        Skill::Security => &roles.security,
        Skill::Sight => &roles.sight,
        Skill::Talk => &roles.talk,
    };
    let is = |model: &Model, role: &Option<String>| role.as_ref() == Some(&model.id);
    let mut able: Vec<Model> = installed.into_iter().filter(|model| is(model, chosen) || !model.is_remote).collect();
    able.sort_by_key(|model| {
        let is_small = model.size_bytes < TOO_SMALL;
        let rank = match skill {
            // The larger they are, the better they program.
            Skill::Code => [!model.codes, false, is_small],
            Skill::Security => [!is(model, &roles.code), !model.codes, is_small],
            // Whoever talks is the most likely to be there already.
            Skill::Sight => [!model.sees, !is(model, &roles.talk), is_small],
            Skill::Talk => [model.codes, false, is_small],
        };
        // In a conversation, what counts is not to wait.
        let is_light_better = matches!(skill, Skill::Sight | Skill::Talk);
        let size = if is_light_better { model.size_bytes } else { u64::MAX - model.size_bytes };
        (!is(model, chosen), rank, size)
    });
    able
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> Block {
        Block::Text { text: text.into() }
    }

    fn file(name: &str) -> Block {
        Block::Attachment { name: name.into(), text: String::new() }
    }

    #[test]
    fn many_messages_show_what_they_ask_for() {
        for (message, expected) in [
            ("O que faz o main.py?", Some(Skill::Code)),
            ("arruma isso ```x = 1```", Some(Skill::Code)),
            ("olha a pasta @projetos/loja", Some(Skill::Code)),
            ("What is CVE-2021-44228?", Some(Skill::Security)),
            ("o login.php tem alguma falha do OWASP Top 10?", Some(Skill::Security)),
            ("põe o token de CSRF no formulário", None),
            ("resume https://example.com/index.html", None),
            ("qual é a última versão do Node.js?", None),
            ("Next.js ou nuxt.js?", None),
            ("arruma o App.js", Some(Skill::Code)),
            ("o que faz o src/chart.js?", Some(Skill::Code)),
            ("me escreve em ana@example.com", None),
            ("oi, tudo bem?", None),
        ] {
            assert_eq!(shown(&[text(message)], None), expected, "{message}");
        }
        assert_eq!(shown(&[file("app.ts"), text("e isso?")], None), Some(Skill::Code));
        assert_eq!(shown(&[file("receita.txt"), text("e isso?")], None), None);
    }

    #[test]
    fn what_a_program_is_called_says_nothing_about_it() {
        assert_eq!(unnamed("corrige o src/auth/seguro.py e o @loja/index.html!"), "corrige o file e o file!");
        assert_eq!(unnamed("oi, tudo bem?"), "oi, tudo bem?");
    }

    #[test]
    fn whoever_began_goes_on() {
        let some = |id: &str| Some(id.to_owned());
        let roles = Roles { security: some("guard"), code: some("large"), talk: some("light"), ..Roles::default() };
        let model = |id, codes| Model { codes, ..Model::named(id) };
        let about = |id, codes| ongoing(&model(id, codes), &roles);
        assert_eq!(about("guard", false), Some(Skill::Security));
        assert_eq!([about("large", false), about("other", true)], [Some(Skill::Code); 2]);
        assert_eq!([about("light", false), about("light", true), about("another", false)], [None; 3]);
        let does = |id, codes, skill| suits(&Model { sees: id == "light", ..model(id, codes) }, skill, &roles);
        assert!(
            does("large", false, Skill::Code) && does("other", true, Skill::Code) && does("light", true, Skill::Talk)
        );
        assert!(
            does("light", false, Skill::Sight)
                && !does("other", true, Skill::Sight)
                && !does("guard", false, Skill::Talk)
        );
        let thanks = [text("valeu!")];
        assert_eq!(shown(&thanks, Some(Skill::Code)), Some(Skill::Code));
        assert_eq!(shown(&[text("esse main.py é seguro?")], Some(Skill::Security)), Some(Skill::Security));
        assert_eq!(shown(&[text("isso é phishing?")], Some(Skill::Code)), Some(Skill::Security));
    }

    #[test]
    fn one_odd_example_does_not_decide() {
        let examples =
            [(Skill::Talk, vec![vec![1.0, 0.0], vec![0.0, 1.0]]), (Skill::Code, vec![vec![0.9, 0.1], vec![0.8, 0.2]])];
        assert_eq!(sorted(&[1.0, 0.0], &examples), Skill::Code);
        assert_eq!(sorted(&[0.0, 1.0], &examples), Skill::Talk);
    }

    #[test]
    fn each_kind_of_work_has_its_order() {
        const GB: u64 = 1_000_000_000;
        let model = |id: &str, size, codes, sees| Model { size_bytes: size * GB, codes, sees, ..Model::named(id) };
        let installed = [
            model("next", 25, true, false),
            model("coder", 18, true, false),
            model("tiny", 1, false, true),
            model("light", 6, false, true),
            model("wise", 26, false, false),
            Model { is_remote: true, ..model("elsewhere", 0, true, true) },
        ];
        let order = |skill, roles: &Roles| {
            let able = candidates(skill, roles, installed.to_vec()).into_iter();
            able.map(|model| model.id).collect::<Vec<_>>().join(" ")
        };
        let free = Roles::default();
        assert_eq!(order(Skill::Code, &free), "next coder wise light tiny");
        assert_eq!(order(Skill::Security, &free), "next coder wise light tiny");
        assert_eq!(order(Skill::Sight, &free), "light tiny coder next wise");
        assert_eq!(order(Skill::Talk, &free), "light wise tiny coder next");
        let some = |id: &str| Some(id.to_owned());
        let chosen =
            Roles { code: some("coder"), talk: some("wise"), sight: some("elsewhere"), security: some("gone") };
        assert_eq!(order(Skill::Code, &chosen), "coder next wise light tiny");
        assert_eq!(order(Skill::Security, &chosen), "coder next wise light tiny");
        assert_eq!(order(Skill::Sight, &chosen), "elsewhere light tiny wise coder next");
        assert_eq!(order(Skill::Talk, &chosen), "wise light tiny coder next");
    }
}
