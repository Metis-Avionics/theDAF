//! Topic taxonomy proofs: the grammar fails closed, the strong types round
//! trip through the canonical wire strings, and the Node-side map is pinned.
//!
//! Contract rows: `workers.topic_grammar` (see theDAF.toml [workers]).

use daf_messaging::worker::topic;
use daf_messaging::worker::topic::{JobTopic, ShardId, TopicError, TopicName};

#[test]
fn typed_topics_render_the_canonical_wire_string() {
    let schedule = JobTopic::Schedule(TopicName::parse("retention").unwrap());
    let flow = JobTopic::Flow(TopicName::parse("create-item").unwrap());
    let export = JobTopic::Export(ShardId::new(7));
    assert_eq!(schedule.to_string(), "schedule.retention");
    assert_eq!(flow.to_string(), "flow.create-item");
    assert_eq!(JobTopic::Mail.to_string(), "mail.send");
    assert_eq!(export.to_string(), "export.7");
    assert_eq!(JobTopic::DeadLetter.to_string(), "worker.dead-letter");
}

#[test]
fn topic_parse_is_the_exact_inverse_of_display() {
    let wires = [
        "schedule.retention",
        "flow.create-item",
        "mail.send",
        "export.7",
        "worker.dead-letter",
    ];
    for wire in wires {
        let parsed = JobTopic::parse(wire).unwrap();
        assert_eq!(
            parsed.to_string(),
            wire,
            "parse(Display(t)) == t for {wire}"
        );
    }
    // and the typed identities survive the trip
    assert_eq!(
        JobTopic::parse("export.7").unwrap(),
        JobTopic::Export(ShardId::new(7))
    );
    assert_eq!(JobTopic::parse("mail.send").unwrap(), JobTopic::Mail);
    assert!(matches!(
        JobTopic::parse("worker.dead-letter").unwrap(),
        JobTopic::DeadLetter
    ));
}

#[test]
fn topic_grammar_rejects_every_wrong_shape_typed() {
    // grammar: [a-z0-9] segments joined by single '-'
    assert!(matches!(TopicName::parse(""), Err(TopicError::Empty)));
    assert!(matches!(
        TopicName::parse("-bad"),
        Err(TopicError::Grammar { .. })
    ));
    assert!(matches!(
        TopicName::parse("bad-"),
        Err(TopicError::Grammar { .. })
    ));
    assert!(matches!(
        TopicName::parse("dou--ble"),
        Err(TopicError::Grammar { .. })
    ));
    assert!(matches!(
        TopicName::parse("Upper"),
        Err(TopicError::Grammar { .. })
    ));
    assert!(matches!(
        TopicName::parse("with space"),
        Err(TopicError::Grammar { .. })
    ));
    let over_long = "a".repeat(topic::TOPIC_NAME_MAX + 1);
    assert!(matches!(
        TopicName::parse(&over_long),
        Err(TopicError::TooLong { max, got }) if max == topic::TOPIC_NAME_MAX && got == topic::TOPIC_NAME_MAX + 1
    ));
    let max_name = "a".repeat(topic::TOPIC_NAME_MAX);
    assert_eq!(
        TopicName::parse(&max_name).unwrap().as_str().len(),
        topic::TOPIC_NAME_MAX
    );
}

#[test]
fn topic_domains_are_strictly_enumerated() {
    // unknown domains, wrong rest shapes and over-wide shards fail loudly
    assert!(matches!(
        JobTopic::parse("schedulex.retain"),
        Err(TopicError::UnknownDomain { domain }) if domain == "schedulex"
    ));
    assert!(matches!(
        JobTopic::parse("schedule"),
        Err(TopicError::BadRest { .. })
    ));
    assert!(matches!(
        JobTopic::parse("mail.forward"),
        Err(TopicError::BadRest { .. })
    ));
    assert!(matches!(
        JobTopic::parse("worker.alive"),
        Err(TopicError::BadRest { .. })
    ));
    assert!(matches!(
        JobTopic::parse("export.shard"),
        Err(TopicError::BadShard { .. })
    ));
    assert!(matches!(
        JobTopic::parse("export.999999"),
        Err(TopicError::BadShard { .. })
    ));
    // a name segment may not hide a second dot
    assert!(matches!(
        JobTopic::parse("schedule.a.b"),
        Err(TopicError::Grammar { .. })
    ));
    // shard round trip: decimal, u16-bounded
    assert_eq!(
        JobTopic::parse("export.65535").unwrap(),
        JobTopic::Export(ShardId::new(65535))
    );
}

#[test]
fn the_dead_letter_lane_is_reserved_to_dispatch() {
    // the taxonomy names the lane; producers may never dispatch into it
    let reserved = JobTopic::DeadLetter;
    assert!(!reserved.is_producible());
    assert!(JobTopic::parse("mail.send").unwrap().is_producible());
    assert!(
        JobTopic::parse("schedule.retention")
            .unwrap()
            .is_producible()
    );
}

#[test]
fn node_schedule_surfaces_map_to_schedule_lanes() {
    // api/src/schedules = {metrics, oauth-cleanup, project, retention,
    // telemetry, tus} — the directus-rs port registers one schedule.<name>
    // lane per surface; the map is pinned so a wave cannot invent a second
    // taxonomy.
    assert_eq!(
        topic::NODE_SCHEDULE_SURFACES,
        [
            "metrics",
            "oauth-cleanup",
            "project",
            "retention",
            "telemetry",
            "tus"
        ]
    );
    for surface in topic::NODE_SCHEDULE_SURFACES {
        let wire = format!("schedule.{surface}");
        let parsed = JobTopic::parse(&wire).unwrap();
        assert!(matches!(parsed, JobTopic::Schedule(_)), "{wire} maps typed");
        assert_eq!(parsed.to_string(), wire);
    }
    // and every Node surface passes the grammar the substrate owns
    for surface in topic::NODE_SCHEDULE_SURFACES {
        assert!(
            TopicName::parse(surface).is_ok(),
            "surface {surface:?} is grammar-clean"
        );
    }
    assert!(matches!(
        topic::schedule_topic("oauth-cleanup").unwrap(),
        JobTopic::Schedule(_)
    ));
}
