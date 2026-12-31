// SPDX-FileCopyrightText: Chariox contributors
// SPDX-License-Identifier: AGPL-3.0-only
//! Unit and 300-name stress tests for zero-cost post-decode local name rescue.
use super::name_rescue::rescue_local_names;

fn invented_17_hints() -> Vec<String> {
    [
        "Chariox",
        "Maren Lind",
        "ToDo",
        "Calendar",
        "Mail",
        "Messages",
        "Browser",
        "Terminal",
        "GitHub",
        "Helsinki",
        "Espoo",
        "Madrid",
        "Miguel",
        "Kallio",
        "Soraya",
        "Vantaa",
        "Lintula",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

/// Builds 300 distinct invented local machine names (Apps, agents, Rooms, Contacts),
/// deliberately including tricky EN/ES/FI-sounding surnames, app names, and room aliases
/// to stress-test false-hit resistance on everyday prose.
fn invented_300_hints() -> Vec<String> {
    let mut out = invented_17_hints();
    let app_stems = [
        "Weatherly",
        "Morningstar",
        "Breadbox",
        "Milkrun",
        "Parkway",
        "Trainline",
        "Dinnerly",
        "Slowpoke",
        "Timely",
        "CaminoApp",
        "VentanaOS",
        "PalomaMail",
        "Tarkisto",
        "Kirjasto",
        "PuistoMap",
        "Leipomo",
        "Maitola",
        "AamuNews",
        "Sääkello",
        "KotiHub",
        "ReittiGo",
        "LentoDesk",
        "MatkaPlan",
        "JunaTrack",
        "RauhaNote",
        "Illalla",
        "HuomenBox",
        "ViestiPro",
        "Kysymys",
        "Vaihto",
        "Reunio",
        "Versioner",
        "Pruebas",
        "TardeBox",
        "PuebloNet",
        "Vueltas",
        "Recuerda",
        "Comprar",
        "Despacio",
        "CenarNow",
        "Llegada",
        "AntesApp",
        "Deployer",
        "QuickFix",
        "ShortTest",
        "BuildBot",
        "MergeFlow",
        "LintGuard",
        "AudioLab",
        "VoiceKit",
        "SoundBar",
        "MicCheck",
        "CallDesk",
        "RingTone",
        "NotePad",
        "TaskGrid",
        "PlanBook",
        "DocVault",
        "CodeBase",
        "SnapShot",
    ];
    for name in app_stems {
        out.push(name.to_owned());
    }
    let first_names = [
        "Aino", "Eero", "Kaisa", "Mikko", "Olli", "Sanna", "Tapani", "Veera", "Alvaro", "Beatriz",
        "Carmen", "Diego", "Elena", "Fernando", "Ines", "Javier", "Lucia", "Mateo", "Nuria",
        "Pablo", "Raquel", "Sergio", "Teresa", "Valeria", "Arthur", "Clara", "Daniel", "Evelyn",
        "Graham", "Hannah", "Isaac", "Julia", "Liam", "Nora", "Oliver", "Priya", "Quentin",
        "Rachel", "Samuel", "Tessa",
    ];
    let last_names = [
        "Korhonen",
        "Virtanen",
        "Mäkinen",
        "Nieminen",
        "Laine",
        "Heikkinen",
        "Koskinen",
        "Järvinen",
        "Lehtonen",
        "Salonen",
        "García",
        "Martínez",
        "López",
        "Sánchez",
        "Romero",
        "Navarro",
        "Torres",
        "Domínguez",
        "Bennett",
        "Carter",
        "Dawson",
        "Edwards",
        "Fletcher",
        "Garner",
    ];
    let mut fi = 0usize;
    let mut li = 0usize;
    while out.len() < 260 {
        out.push(format!("{} {}", first_names[fi], last_names[li]));
        fi = (fi + 1) % first_names.len();
        li = (li + 1) % last_names.len();
        if fi == 0 {
            li = (li + 3) % last_names.len();
        }
    }
    let rooms_and_agents = [
        "design-review",
        "release-train",
        "finland-ops",
        "madrid-sync",
        "mobile-qa",
        "kernel-audio",
        "build-farm",
        "sprint-board",
        "billing-desk",
        "docs-triage",
        "alpha-agent",
        "beta-helper",
        "gamma-watch",
        "delta-scout",
        "omega-runner",
        "nordic-room",
        "iberia-room",
        "london-desk",
        "berlin-hub",
        "tokyo-watch",
        "orion-bot",
        "polaris-ops",
        "vega-agent",
        "altair-room",
        "rigel-sync",
        "sirius-qa",
        "deneb-ci",
        "capella-ui",
        "procyon-db",
        "spica-net",
        "antares-sec",
        "canopus-ux",
        "arcturus-dev",
        "aldebaran-ops",
        "fomalhaut-qa",
        "regulus-ci",
        "castor-ui",
        "pollux-api",
        "bellatrix-web",
        "mintaka-ios",
    ];
    for name in rooms_and_agents {
        if out.len() >= 300 {
            break;
        }
        out.push(name.to_owned());
    }
    assert_eq!(out.len(), 300);
    out
}

const ORDINARY_PROSE_NO_NAMES: &[(&str, &str)] = &[
    // 6 no-name control clips from Round 2
    ("en", "Please check the weather tomorrow morning and remind me to buy bread and milk on the way home."),
    ("en", "The train arrived five minutes early, so we walked slowly through the park before dinner."),
    ("es", "Por favor revisa el tiempo mañana por la mañana y recuérdame comprar pan y leche de camino a casa."),
    ("es", "El tren llegó cinco minutos antes, así que paseamos despacio por el parque antes de cenar."),
    ("fi", "Tarkista huomisaamun sää ja muistuta minua ostamaan leipää ja maitoa kotimatkalla."),
    ("fi", "Juna saapui viisi minuuttia etuajassa, joten kävelimme rauhallisesti puiston läpi ennen illallista."),
    // 20 prose sentences
    ("en", "One of them left early before the meeting finished."),
    ("en", "Let me think for a second before we answer."),
    ("en", "She is the first person to test this build."),
    ("en", "I have two short replies to send tonight."),
    ("en", "That was once in a lifetime, honestly."),
    ("en", "Nobody wanted to be the third wheel at dinner."),
    ("es", "Uno de ellos salió antes de terminar la reunión."),
    ("es", "Espera un segundo que reviso el mensaje."),
    ("es", "Ella fue la primera persona en probar esta versión."),
    ("es", "Tengo un mensaje corto y dos preguntas rápidas."),
    ("es", "Había una vez un pueblo pequeño cerca del mar."),
    ("es", "Me dio cien vueltas al asunto antes de decidir."),
    ("fi", "Yksi heistä lähti aikaisin ennen kokouksen loppua."),
    ("fi", "Odota hetki, luen ensin tämän yhden viestin."),
    ("fi", "Hän on ensimmäinen henkilö, joka kokeili tätä."),
    ("fi", "Minulla on kaksi lyhyttä kysymystä huomisesta."),
    ("fi", "Tämä on ainoa kerta kun näin sen tapahtuvan."),
    ("fi", "Toinen vaihtoehto tuntuu paljon paremmalta nyt."),
    ("es-en", "One of them dijo que el deploy está listo para hoy."),
    ("es-en", "Solo queda un pequeño fix y two short tests antes de cerrar."),
    // 6 extra everyday sentences with words close to our 300 invented names
    ("en", "Tomorrow morning the market opens after we deliver the wooden cabinet."),
    ("en", "Open the window before the meeting starts and bring warm coffee."),
    ("es", "Todo salió perfecto en la ventana del salón y luego fuimos al camino."),
    ("es", "Avisa si el tiempo cambia esta tarde antes de salir del pueblo."),
    ("fi", "Kävin kirjastossa hakemassa uuden kirjan ja tarkistin junan aikataulun."),
    ("fi", "Koko sovellus toimii nopeasti eikä puhelin kuumene pitkässä puhelussa."),
    // Ordinary English "to do" verb phrases must stay untouched even when "ToDo" is in hints (#5009 P2)
    ("en", "We went on to do the dishes."),
    ("en", "Come in to do the laundry right now."),
    ("en", "Check on to do the review with them before Friday."),
    ("en", "Sit down and to do the math carefully."),
    ("en", "We need to do window repairs today."),
    ("en", "Come in to do window repairs today."),
    ("en", "We need to do app updates today."),
];

#[test]
fn rescues_misheard_local_names_and_preserves_finnish_suffixes() {
    let hints = invented_17_hints();
    assert_eq!(
        rescue_local_names("Where is Marin Lind right now?", &hints),
        "Where is Maren Lind right now?"
    );
    assert_eq!(
        rescue_local_names(
            "Check the browser tab for Chariot. Then tell Maren Linz.",
            &hints
        ),
        "Check the Browser tab for Chariox. Then tell Maren Lind."
    );
    assert_eq!(
        rescue_local_names(
            "Open calendar and to do, then send an email on Hitub.",
            &hints
        ),
        "Open Calendar and ToDo, then send an email on GitHub."
    );
    assert_eq!(
        rescue_local_names("Open the to do app and add milk in to do.", &hints),
        "Open the ToDo app and add milk in ToDo."
    );
    assert_eq!(
        rescue_local_names("We went on to do the dishes.", &hints),
        "We went on to do the dishes."
    );
    assert_eq!(
        rescue_local_names("We need to do window repairs today.", &["ToDo".to_owned()]),
        "We need to do window repairs today."
    );
    assert_eq!(
        rescue_local_names("Switch to the to do window.", &["ToDo".to_owned()]),
        "Switch to the ToDo window."
    );
    assert_eq!(
        rescue_local_names(
            "Lähetä viesti Maren lintille kello 14:30 laskusta 425 euroa Karjoks-sovelluksessa.",
            &hints,
        ),
        "Lähetä viesti Maren Lindille kello 14:30 laskusta 425 euroa Chariox-sovelluksessa."
    );
    assert_eq!(
        rescue_local_names(
            "Avaa kalendasovelluksessa ja tarkista Messakesovellus.",
            &hints,
        ),
        "Avaa Calendar-sovelluksessa ja tarkista Messages-sovellus."
    );
}

#[test]
fn three_hundred_invented_names_produce_zero_false_hits_on_ordinary_prose() {
    let hints = invented_300_hints();
    assert_eq!(hints.len(), 300);

    let mut false_hits = Vec::new();
    for &(lang, sentence) in ORDINARY_PROSE_NO_NAMES {
        let out = rescue_local_names(sentence, &hints);
        if out != sentence {
            false_hits.push(format!("[{lang}] IN={sentence:?} OUT={out:?}"));
        }
    }
    assert!(
        false_hits.is_empty(),
        "expected 0 false hits with 300 names, got {}:\n{}",
        false_hits.len(),
        false_hits.join("\n")
    );

    // Even with 300 hints loaded, real target names are still rescued cleanly.
    assert_eq!(
        rescue_local_names(
            "Open calendar and to do for Chariot and Marin Lind.",
            &hints
        ),
        "Open Calendar and ToDo for Chariox and Maren Lind."
    );
}

#[test]
fn row3142_preserves_ordinary_words_near_app_names_without_app_context() {
    let hints = invented_17_hints();
    // "message" is close to "Messages" but ordinary prose without an app context must stay intact.
    assert_eq!(
        rescue_local_names("I sent a message.", &hints),
        "I sent a message."
    );
    assert_eq!(
        rescue_local_names("Check the message before leaving.", &hints),
        "Check the message before leaving."
    );
    assert_eq!(
        rescue_local_names("Check message before leaving.", &hints),
        "Check message before leaving."
    );
    assert_eq!(
        rescue_local_names(
            "Add a contact and change a setting.",
            &["Contacts".to_owned(), "Settings".to_owned()]
        ),
        "Add a contact and change a setting."
    );
    // Genuine misheard app name inside an explicit app context still rescues cleanly.
    assert_eq!(
        rescue_local_names("I sent a message in Messakes.", &hints),
        "I sent a message in Messages."
    );
}
