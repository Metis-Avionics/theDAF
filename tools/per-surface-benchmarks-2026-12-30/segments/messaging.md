# Segment 4 — Messaging surface: theMQL / daf-messaging vs Floci-SNS

Status: **DOCUMENTATION-ONLY. Semantic mismatch named; no run.**

## The surfaces only partially overlap

- **Floci-SNS** emulates AWS SNS: topic publish → fanout to
  subscribers (e.g. SQS queues), fire-and-forget, at-least-once,
  no queryable message log as the primary abstraction.
- **theMQL** is a message-*query* runtime: messages are a queryable
  log (semantics/transport/estimation are its published crate
  family). **daf-messaging** is theDAF's job/message substrate
  (hand-rolled worker substrate; at-least-once + idempotent effects
  per the recovered rulings).

A publish→fanout latency profile run against SNS would measure a
fire-and-forget fanout; the same profile against theMQL would
measure a queryable-log write. Same words ("messaging"), different
guarantees — the persistence/query semantics do not match, so by
this pack's rule the mismatch is the result.

## The practical blocker, also named

No theMQL clone exists locally (scalability programme, Lane C:
GitHub head recorded, workplan owed), and daf-messaging has no
standalone runnable harness in this estate. There is nothing on our
side to point a harness at today. Floci-SNS itself is up (health
endpoint listed `sns: running` in this pack's session), but a
one-sided run would be a baseline without a segment — the queue
segment already covers the SQS half of any SNS→SQS fanout.

## What would make this segment real

1. A theMQL clone + a publish/query harness expressing the profile
   both sides can honour (e.g. publish N × 256 B to a topic/log,
   consume all, measure round-trip — accepting that the queryable-log
   guarantee is *extra* semantics on our side, priced into the
   write).
2. Or a daf-messaging harness on the same profile as the queue
   segment, with SNS→SQS as the comparator path — noting the fanout
   hop makes it a two-queue profile, not a one-queue one.

## Verdict (messaging surface only)

No verdict. The segment is defined, the semantic mismatch
(fire-and-forget fanout vs queryable message log) is recorded, and
the missing local counterpart is an owed build, not a number.
