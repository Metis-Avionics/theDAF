# Licence terms — the licence check, in plain language

This clause is part of the licence terms for software built on theDAF
(the Data Access Factory) by Metis Avionics. It is written to be read,
not buried: it ships with the code, in the same words, at normal size.
If any other document disagrees with this clause about what the licence
check does, this clause is the one that describes the software.

## What the licence check is

Software built on theDAF carries a licence check (`daf-licence`). When
a licensed service starts, and again at intervals while it runs, the
service reads a **licence token**: a small file that you, the operator,
hold on your own machine. The token states, in readable form:

- who the licence is issued to (the licensee),
- what it covers (the scope of use),
- when it was issued and when it expires,
- the grace period that applies after expiry.

The token is signed by Metis Avionics with an ML-DSA-65 signature
(FIPS 204, post-quantum). The service verifies the signature **locally,
on your machine, with no network connection**. Verification needs no
account, no server of ours, and no internet access.

## What happens in each state

- **Valid licence.** The service runs in full. Nothing is reported
  anywhere.
- **Expired, inside the grace period.** The service still runs in
  full. It prints and logs a clear warning naming the licence, the
  date it expired, and how much grace remains, so the operator can
  renew in good time. The warning is loud on purpose: you will not be
  surprised later.
- **Expired, grace period used up.** The service **declines to
  start**. The error message names the licence state, the dates, and
  how to renew. A service that is already running when its grace runs
  out reports the same state at its next scheduled check.

## What the check never does

- **No remote switch.** There is no signal Metis Avionics can send to
  stop your service. Enforcement is a function of the token you hold
  and the date — nothing else. If our company disappeared tomorrow,
  every valid token would keep verifying until its own expiry.
- **No phone-home.** The check makes no network calls, sends no
  telemetry, and reports nothing to us.
- **No hidden state.** The check keeps no secret counters or hidden
  files. Its inputs are the token file, the licensor's public key
  (published with the software), and the clock.
- **Your data is never touched.** The check gates *service start*
  only. It never reads, moves, encrypts, withholds, or deletes your
  data. Whatever the licence state — valid, grace, or refused — you
  can always read and export your data with ordinary tools. A lapsed
  licence is a contract matter, never a hostage situation.

## Renewal

Renewal means receiving a new token. To renew, contact Metis Avionics
through the channel named in your licence agreement, before or during
the grace period. Installing a renewed token is copying one file; the
service then starts normally. No reinstallation, no migration.

## The honest limit, stated up front

theDAF is open code, and this check is part of that open code. A
determined operator with the source can remove the check, and no
software measure in this design pretends otherwise. What removal
changes is your legal and practical position, not a technical lock:

- running the software with the check removed, or after a licence has
  lapsed, is a breach of these licence terms;
- support, updates, and security fixes are provided only for licensed
  deployments;
- where a deployment needs to *evidence* its licence (for example to
  an auditor or a customer), Metis Avionics' policy tooling can issue
  attestation evidence for a deployment that presented a valid token.
  A deployment that removed the check can produce no such evidence.

The force of this clause is contractual and practical. That is a
deliberate design choice, and this clause is where we say so.
