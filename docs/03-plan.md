# Palaver — rough implementation plan

Draft 3 (MoQ-based design). Goal: something people can use as early as possible, without
throwaway code. **The final crate boundaries, the khef protocol and the plan format exist from
phase 1**; each phase replaces a trivial implementation behind a boundary with a real one.

| Boundary | First implementation | Later |
|---|---|---|
| Rendezvous | Ticket (invite link with addresses) | mDNS, mainline DHT, TURN-like fallback |
| Admission | Shared secret in ticket | PAKE on password |
| Topology | Simple rule (every capable node is a transit khef; peer with the nearest two) emitted as a real plan | Scored, capacity-aware plans |
| Conductor | Meeting creator; no succession | Hand-over, succession |
| Routing | Default per-participant routes only | Per-track entries, caps, contingencies |
| Rate control | Fixed bitrates, one rendition | Simulcast, shedding, marking, adaptation |
| Media security | QUIC/TLS per hop | Frame encryption |
| Codecs | Opus + software H.264, then hardware H.264 on Windows (phase 2) | Hardware H.264 on the other platforms |
| UI | egui harness | Product shell |

Development flow and test tiers: [04-dev-environment-and-flow.md](04-dev-environment-and-flow.md).
Spikes are local and thrown away; only their written conclusions are kept (`docs/spikes/`).

## Phase 0 — spikes

Status: 1–6 done (see `docs/spikes/01-transport.md`, `02-moq-relay.md`, `03-topn-audio.md`,
`04-media.md`, `05-simulator.md`).

1. **Transport**: does iroh 1.0 give datagrams, per-group uni streams and usable connection
   stats? Can two NATed nodes connect with no n0 relay, using a member as introducer? Cost of
   quinn + own punching instead?
2. **MoQ profile**: minimal khef over our transport trait — two khefs, an in-memory client
   each, one video track subscribed by name end to end. Can MOQtail or `moq-net` serve as wire
   codec only? Which draft do we pin?
3. **Khef chain**: three khefs in a line (A–B–C); hop-by-hop subscribe from a routing table;
   re-route with dedupe (target zero loss); crash recovery time.
4. **Top-N audio**: 50 simulated publishers over a khef tree; convergence, per-link count ≤ N,
   speaker-change latency; datagrams vs stream-per-object under 2–5% loss.
5. **Media parts**: originally "libwebrtc à la carte". Outcome: no libwebrtc; `sonora`, libopus
   1.6, `cpal`, own jitter buffer, own video interface (Linux and Windows tested).
6. **Simulator**: choose or build the deterministic harness. Outcome: build our own.

Exit: transport, draft and codec approach chosen; workspace skeleton; CI on Linux/Windows/macOS.

## Phase 1 — audio through khefs, headless first

- `moq-wire` (our own draft 22 codec for the profile, cross-checked against
  `moqtap-codec` in tests), `proto`, `khef-core`, `net` (QUIC + in-memory), `control` (reports and plan as
  tracks, flood rule), `sdk`, `bot`, `guards`.
- Ticket join (several entry points, multiple addresses per node); creator is conductor; real
  plan format; one audio overlay tree. Known limit until phase 3: if a node in the middle of
  the tree leaves, audio between the parts it joined stops until a new plan, and if it was the
  conductor there is none.
- `moq-wire` also needs subgroup streams in this phase: control tracks are too large for
  datagrams.
- Audio: capture → processing → Opus → datagram objects → khefs → jitter buffer → playout;
  top-N in its simplest form; synthetic sources.
- Simulator tests from day one, including a three-node line with no A–C link.
- Minimal egui app on the SDK. Playout in two channels, each voice heard where its picture
  is (design section 14).
  - Playout is driven by the speaker: the device asks for sound and the frames are made
    then. A timer beside the device is a second clock, and two clocks drift apart.
  - A check of the microphone (and later the camera) before joining, and again from
    inside a meeting: a meter, hearing yourself back, an input gain to set, and a hint
    when the microphone is very quiet.

**Demo 1:** a voice call between a few machines from a pasted link, with bots filling the room.

## Phase 2 — video, multi-khef

- Video: capture, encode behind our own interface (openh264 software first, then Media
  Foundation hardware on Windows in this phase), group per stream, subscribe by name, keyframe
  requests, tiles. In this order (agreed 2026-11-22):
  1. Camera to window on one machine. Done on Windows: the picture type, a moving
     pattern, a tile in the window that shows this machine's own picture, and capture
     behind a crate of our own (`palaver-camera`). To do: the same on macOS and Linux;
     choosing among several cameras; a camera plugged in or taken away while the
     program runs; and not having the camera on outside a meeting.
  2. Encode and decode in a loop on one machine, behind our own interface, with the
     pattern as a source for tests. Done in software (openh264); to be tried on the
     Windows machines, and on a camera's pictures, which are harder to code than the
     pattern's.
  3. One video track across a link, at one size: streams in the wire code, subscribe
     by name, keyframe requests. In four pieces:
     a. The session: a single track asked for by name, its groups passed on as they
        arrive, a new group asked for. Done.
     b. The khef: who is asked for a track (to begin with, the neighbour on the audio
        tree's path to its publisher), a subscription carried hop by hop, groups
        forwarded, requests for a new group passed up once for many askers, and a track
        produced only while someone wants it. Done.
     c. The node and the SDK: video tracks in the plan, a sender that makes groups from
        coded frames and a receiver that turns them back into pictures. Done.
     d. The app and the bot: the pattern sent, and a tile for someone else's picture.
        Done; to be tried between machines.
  4. Tiles for everyone (done: everyone's one size, each decoded), then simulcast and
     choosing a size for each tile, in three pieces:
     a. What a camera offers said in full in the report and the plan, and changed
        while the meeting lasts. Done.
     b. Pictures made smaller, and a sender for each size on offer (180p at 150 kbit/s,
        360p at 500, 720p at 1500, each made only while watched). Done.
     c. Each tile watches the smallest size that covers it, and changes over without
        a gap; the bot offers all three. Done: the size follows how large the
        picture is drawn and nothing else; following what the network can carry
        comes with the work on bad networks.
  5. Hardware encoding on Windows. Done for the encoder (Media Foundation, with the
     processor's encoder wherever the hardware has none or gives up; the Lab can
     choose). Left for later, each where a measurement calls for it: decoding on the
     hardware; handing the encoder a picture that is already on the graphics card
     (with camera capture); making the three encoders off the thread that shows the
     pictures (each takes a quarter of a second to start); and, before anything is
     given out, a Windows without Media Foundation (the N editions), where the
     program as built would not start at all.
- Default routes, hop-by-hop resolution, dedupe; every edge khef peered with ≥2 khefs.
- Roster, self mute (of the microphone, done; of the camera, to do: see "Turning the
  camera off"), host role, catalog track.
- Stats overlay; diagnostics bundle; local multi-bot end-to-end tests.

**Demo 2 (first user-usable build):** 4–8 people with audio and video on Windows/macOS/Linux,
joining by link, media crossing more than one khef.

## Phase 3 — the thesis: khefs and conductor move

- Reports with health and link metrics; scored, capacity-aware plans; hysteresis.
- Hitless rebalancing of a working meeting, for latency and to move load off congested
  links: make-before-break for video routes and for the audio tree (design section 6).
  Order agreed 2026-12-03: nothing moves a link until moving one loses nothing. First
  the audio tree (done 2026-12-03: links retiring beside the tree until the new tree is
  reported carrying; a simulator test replaces a link under two talkers and counts
  every frame). Then video routes (done 2026-12-03: the old way kept until the new has
  begun a group, and a group part way taken over where it stands; a simulator test
  moves a node that watches and is watched, and counts every frame). Then the wiring
  rule (done 2026-12-07): the tree's middle is the tree's own and not whoever conducts,
  and a newcomer is moved once, alone, to a place nearer the middle when the link for
  it is up (the plan carries who is waiting, `audio_placing`). Nobody settled is moved
  until rebalancing proper. A simulator test grows a meeting of seven as a chain, each
  let in by the one before, under someone talking: it ends at most four links from end
  to end (a line would be six) and no listener misses a frame.
  To put a tree in shape by hand (2026-12-07): beside that button, "Rebalance the
  wiring" treats everyone at the edge of the tree as new, once: each is hung nearer the
  middle where there is room, at once if the link is up and as a newcomer is if not. A
  layer at each press, until it says nobody could be moved.
  To try a move by hand (2026-12-05): whoever conducts has "Move someone in the wiring"
  in the Lab, which hangs someone at the edge of the tree from another node; the Map
  draws the link on its way out in the ember colour until it is let go. Trying it
  found two faults, both put right with it: a report that differed only in a link
  having begun to carry audio did not have the conductor look at its plan again, so
  a link replaced by one that was already up was not let go until something else
  changed; and while the way to a picture changed, two khefs could each take it from
  the other, one taking its own pictures come back for the new way delivering.
  What a move costs is counted (2026-12-05): each khef counts the packets of sound
  it was given twice and the bytes of pictures it had no use for, and the Network
  tab says them for this machine. The simulator holds a move to nothing coming twice
  while the wiring stands still, the old link let go within the least time between
  two reports and a little, and no more sound twice than is said in that time. When
  sound travels by two trees at once, as designed, what comes twice by design will
  have to be told apart from this.
  What goes astray is asked for again (2026-12-05). A khef asked for a track by the
  neighbour it is still being sent it by, while the way turns about, refuses with
  the draft's "retry after" set to a tenth of a second: the asker owns the asking
  again, and the refuser keeps nothing in mind. A neighbour that was asked
  (for the track, or for a key frame) and begins no group in three seconds is asked
  again on the request that stands, by the draft's `REQUEST_UPDATE`: it cannot pass
  the request on the way, and the neighbour is never left with no watcher, so the
  camera is not told to stop. If three more bring nothing the request is given up and
  made afresh, then waited for six and six, twelve and twelve, up to thirty: for a
  key frame nobody passed on or a request a khef forgot. (The draft, 3.1, makes a
  second request for a track a second subscription, not a replacement of the first:
  so the first is not left standing beside it.) (A camera
  turned off is not in the plan, so nobody is asking it.) A key frame asked of a
  khef that cannot yet ask for the track is not lost: when it can, it asks as every
  beginning asks, with a key frame.
  A change of way that is planned costs no key frame (2026-12-06). The new neighbour
  is asked to carry on from the next frame of the group under way (the draft's filter
  for the next object, and no request for a new group). A khef now knows where one
  frame ends and the next begins in what it passes on: it begins a neighbour's stream
  part way through a group at a frame's beginning (the stream's header says it is
  not the group's first), and takes a group up from the new way between two frames,
  holding what the new way brings ahead of the old until the old has reached it. A
  key frame is asked for only by someone who has none of the track (a new watcher,
  this node's own client), or where frames were lost. A link coming up, a plan that
  changes nothing for a track, and a request made again after "not yet" no longer
  ask for one either. In the simulator five moves in a meeting of six, with every
  camera watched, cost no key frame and no frame; what comes twice is as before.
- Graceful transit-khef leave/resignation, make-before-break; simulator invariant "zero lost
  objects" and a real-network audio-continuity test. For whoever leaves (agreed
  2026-12-05): their own sound and picture stop at once, both ways; while their khef
  is still carrying for others they are shown that it is ("Handing over your
  connections…"), for three seconds at the most; then the start screen. Someone at
  the edge of the tree, carrying for nobody, goes at once.
- Contingency next-hops and crash recovery with a measured bound; the second audio overlay tree
  (no node in the middle of both), so losing any one node leaves audio uninterrupted.
- Conductor hand-over within the 3 s cap; succession on crash. The control logic is
  done (2026-12-08); what is left is under "Who conducts next" in the backlog.
- **Rate-control spike** (end of phase): throttle the middle link of a khef chain and the
  publisher uplink; compare receiver-side switching with khef-side track swap; decide the
  design for phase 4.

**Demo 3 (viability):** whoever carries the media — and the conductor — quits and nobody notices;
a machine is killed and the meeting recovers in under a second.

## Phase 4 — real discovery, rate control, scale to 25–50

- Open question for the password work: a PAKE stops offline guessing at admission, but
  anything else an outsider can see that is derived from the password (the meeting tag on
  the wire, announcements encrypted under the rendezvous key) can still be tested against
  guesses without dialling. Either keep those from outsiders or accept that Argon2id is
  their only protection.
- Meeting id + password: Argon2id/HKDF, PAKE admission; mDNS and DHT rendezvous;
  member-as-introducer punching; headless node as a reachable khef.
- Simulcast; priority shedding, congestion marking, rendition switching per the spike; uplink
  adaptation; caps and per-track routes; hardware H.264 on the remaining platforms.
- Audio adaptation to loss: turn Opus DRED on (and FEC off, or the bitrate up) on links that
  show bursts of loss; phase 1 sends FEC only.
- Audio bitrate and FEC budget: the phase 1 defaults (32 kbit/s, FEC planning for 15% loss)
  are placeholders nobody has listened to. FEC is paid for out of the bitrate, not added to
  it, and a higher loss setting moves more bits from the voice to its backup copy, so a
  constant 15% costs quality on a good link. To do: measure the copy's share of a packet at
  5%, 10% and 15%; listen to speech at 32 and 40 kbit/s with and without loss; pick fixed
  defaults from that; then set the loss figure from what each path measures, and raise the
  bitrate with protection where the link allows.
- Control hardening: plan deltas, convergence at 50 nodes.
- Emulated-network matrix; nightly soak; distributed bot runs (cloud VM added here).
- Frame encryption (prerequisite for any non-member relay), then optionally a public MoQ relay
  network for rendezvous and unreachable nodes.

**Demo 4:** 25–50 participants (humans plus bots) across home networks with only a meeting id and
password, surviving khef and conductor churn.

## Phase 5 — product

- Product UI shell (Flutter or Slint), installers, auto-update, accessibility.
- Moderation: remote mute enforced at the publisher's edge khef and upstream, kick, lock.
- Screen sharing, chat/data tracks, whiteboard. Shared computer sound and music as a track
  of two channels, without voice processing.
- SDK bindings (Python first); reference recorder and transcriber participants.
- Thin web client, if wanted.

## Phase 6 — mobile

- iOS/Android shells over the same SDK; platform voice processing; background rules.
- Phones run an edge khef only, or attach as thin clients; transit duty as a last resort.

## Backlog

Topics that need a design before they can be scheduled.

### Calling someone, and knocking

A ticket that is always on: its owner's node stays up, and whoever holds the ticket can
call. It is a meeting whose joiners knock and wait to be let in, which is also the host
approval the design defers, so the two should be designed together. What it needs beyond
a meeting: a way to find a node whose address has changed since the ticket was made
(rendezvous; the ticket coming back does not work when nobody is there to paste it), a
key that outlives one meeting, one ticket per contact so that one person can be cut off,
and a place in private mode, because being always on shows ticket holders when you are
online.

### Microphones the system has already processed

Windows can clean the microphone before an app gets it ("Voice Focus", "Voice Clarity").
Measured on a USB headset (2026-11-21), in the loudest quarter second of speech as
captured: -63 dB with both on, -44 dB with one off, -35 dB with both off. With either on,
the quiet between words was exact digital silence, and coughs and whistles never arrived.
Our own cleaning then works on top of someone else's: the level control lifted the
faintest of these by only 17 dB in thirty seconds, where it brings a voice at an ordinary
level to its target within seconds.

- Done: the microphone check notices it, before a meeting and during one, by the sound
  alone (dead silence between sounds, meaning under one step of 16 bits, which is how
  the recordings above were kept; nothing but dead silence; a voice that stays faint), which works the same on every system, and says where to look on the system it
  is on.
- To do, and particular to each system: ask the system itself instead of inferring it.
  Whether its voice effects are on for this device and whether the app is allowed the
  microphone at all (Windows and macOS each have their own way to ask); reading and
  setting the device's input level, so that a faint microphone can be raised from here;
  and choosing a microphone other than the default. To be checked on a Mac: what an app
  refused the microphone is given (silence, or an error on opening).
- Seen on a handheld's built-in microphone (2026-11-22; its choices are Off, Device
  Default Effects and Voice Clarity): with them off, the far end heard a pulsing hiss
  all the time, which a headset on another machine does not give. Recorded with its
  speaker silent: the microphone's own noise is at -40 dB, mostly below 500 Hz, and its
  voice only some 10 dB above that. Our cleaning brings the noise to -47 dB and holds
  it steady, so the pulse is not made there. Run through the encoder, that noise is
  sent in stretches of a few hundred milliseconds with nothing between: the encoder
  cannot settle whether it is worth sending, and the far end, which plays silence when
  nothing comes, hears it come and go. With noise suppression at its "high" setting
  (18 dB, against 12) the same recording is withheld cleanly between words, but for
  the small packet Opus sends every 400 ms, which may itself be heard as a tick over
  silence. (An earlier recording through that machine's own speaker showed only the
  speaker feeding the microphone, and does not count.)
- So the advice cannot be "always turn the system's cleaning off": the check says it
  often sounds better, and to turn it back on if the microphone hisses.
- To do, in this order: stronger noise suppression, at least for a microphone this
  noisy, judged by ear for what it does to a voice; and at the far end a quiet noise
  kept up through silence in place of nothing, so that what is sent and what is
  withheld do not sound so different.
- To find out: whether the level control can be made to climb faster for a faint voice
  (its settings, or a first guess at the gain from the first seconds of speech), without
  bringing up the noise of a quiet room when nobody is talking.

### The firewall on the machine that starts a meeting

Found on the first call between two machines (2026-11-21, two Windows machines on one
home network). The joiner needed nothing: a firewall lets in the answers to what its own
machine sent. The creator was unreachable, silently, for two reasons that each sufficed:
Windows had no rule for the program (and showed no prompt asking for one), and the home
network was marked Public. With a rule for the program and the network marked Private,
the call was good at once.

- **The installer adds the rule** (decided 2026-11-21): one rule for our program,
  incoming UDP, on every kind of network; named, said in the installer, and taken away
  on uninstall; through the firewall's own interface. Every kind of network because home
  networks are often marked Public and a meeting that fails there fails without a word;
  what it exposes is a port that refuses anyone who does not know the meeting's secret.
- **The app notices** when it has been in a meeting for a while and nobody has ever
  reached it, says what that usually means, and offers to add the rule (one prompt for
  permission). This covers installs without administrator rights and the bare program.
- It cannot cover other firewalls or a company's policy. The way not to depend on a rule
  is for both ends to send first, which is what rendezvous (phase 4) brings to the one
  case that needs it: reaching the creator, who does not yet know the joiner exists.
- Heard on that call: the delay is low enough that, with both machines in one room, the
  talker's own voice and its copy from the other machine are hard to tell apart.

### Noise suppression: how much, and who decides

What there is (`media::process`): WebRTC's suppressor as ported in `sonora`, at its
default strength ("moderate", about 12 dB) unless told otherwise: `Settings` carries
the strength, and `palaver-harness --noise low|moderate|high|veryhigh` sets it, to try
by ear. It turns down steady noise (a fan, a hum, hiss: more than 10 dB in the
tests) and does little for sudden sounds: a keyboard, a dog, someone else talking in the
room. Tested on made-up hiss only, not on a real fan or a street.

- **Settings for the user** (wanted, 2026-11-22). At the least: noise suppression on or
  off, and how strong; echo cancelling and level control on or off. They belong with the microphone check,
  where the effect can be heard at once. A musician, or someone whose system already
  cleans the microphone, wants them off.
- **Chosen for the user where it can be** (done): tried by hand first, `--noise high` on
  the handheld with its system's cleaning off took the pulsing hiss away (2026-11-22,
  by ear). Now the check's ear says when a microphone is noisy (the quietest tenth of
  five seconds at -50 dB or above), and the sound thread then turns suppression up to
  "high" for the rest of the call, without starting the processor again. `--noise`
  with a strength fixes it; `--noise auto` is the default. The details say when it is
  on. To find out: what "high" costs a voice, where the line between a noisy
  microphone and an ordinary one should be (one noisy and no quiet one measured so
  far), and whether it should come down again.
- **Stronger suppression**, if the default proves too little once it can be heard in the
  app: `sonora`'s higher levels (more noise gone, at some cost to the voice), or a neural
  suppressor (RNNoise, DeepFilterNet) as a stage of its own, which is what goes after
  the sudden sounds.
- To measure first: real noise, and what each level costs the voice.

### Echo cancelling on real devices

With headphones there is no echo, and the canceller should do nothing. Measured on a real
headset with the system's own voice effects off (2026-11-21, twenty seconds against a
made-up other voice): nothing of the other voice came through, and the talker came out
as loud while the other voice played as alone, but for one dip of 8 dB three seconds
in. An earlier run that showed the talker 3 to 20 dB down was through the system's
effects and a clipping gain, and does not count.

One call with speakers so far (2026-11-21, the handheld's own, against a headset at the
other end): no echo was heard, but its microphone is faint enough to need a voice close
to it, so little of the speaker's sound can have reached it. Not a hard test.

Not yet measured: speakers at an ordinary level, where there is an echo to remove. Until it is, keep in mind
the ways out if it disappoints: tuning the canceller, turning it off when the output is
headphones (where the system can say), and a switch for the user.

### How little delay

Read on a call between two Windows machines on one home network (2026-11-21): each
voice's jitter buffer at 40 to 60 ms, nothing late, under 1% lost and nearly all of that
rebuilt. The delay we add is then mostly two waits that do overlapping work: the jitter
buffer's floor (two frames, 40 ms) and the sound kept waiting for the speaker (40 ms). A
frame decoded and waiting for the speaker is already safe from a late packet behind it.

- Tried with no floor, no margin and a lead of 20 ms on the same two machines: heard
  60 ms after arriving, nothing lost or late. Those are now what `palaver-harness` starts
  with (`--floor`, `--margin` in frames and `--lead` in ms still set them).
- The buffer starts at two frames whatever its floor, so the first seconds are covered
  while it learns the network, and comes down from there. It comes down without
  dropping speech where it can: in a pause it moves straight to its target, as far as
  the silence reaches; between pauses it skips a quiet frame, and a voiced one only
  after waiting two seconds for a quiet one.
- To do: playing a little faster or slower without changing the pitch (taking out or
  repeating whole periods of the voice, as WebRTC's buffer does). It catches up without
  waiting for a pause, grows the delay mid-sentence without a gap, and lets the delay be
  set finer than one 20 ms frame, which is what stands between a good network and a
  buffer of nearly nothing: a few milliseconds of spread now round up to a whole frame.
- To decide: whether a voiced frame should ever be skipped to come down, or the buffer
  should always wait for the pause.
- Further off: frames of 10 ms, which halve the wait to fill a frame and let the buffer
  move in smaller steps, for more packets a second.

Not pursued: Windows runs timers about 15 ms late unless asked for finer ones (seen in
the details on both machines). Nothing on the sound's way is driven by a timer, and the
jitter buffer takes up what it adds elsewhere. To revisit only if a gauge points at it.

### Routing video apart from audio

To begin with a video track is asked for along the audio tree: the neighbour on the
tree's path to its publisher. That needs nothing new in the plan, and it is wrong for
anything but small meetings: it puts every picture on the links that carry every
voice.

What it will have to go on: every node says in its report which video tracks it is
watching (added 2026-11-28, to count a track's watchers), so the conductor knows who
wants what from whom.

Wanted (2026-11-23): video routed in step with audio and apart from it. Audio gets the
best path, for delay and for room; video is fitted in around it, to spread the load
between machines and to use each path for what it can carry. The conductor already
gathers what this needs (each node's links and their measurements) and the design
already has the place for the answer (the plan's routing table, section 7: a default
route for each participant, finer entries where wanted, more than one next hop).

To work out:

- What a route is chosen by: what a link can carry beyond its audio, how many pictures
  already cross a machine, how many hops.
- Congestion: what a khef does when a link cannot take what is routed over it (a
  smaller size, fewer pictures, another path), who decides, and how fast; with rate
  control in phase 4.
- Changing a route under a picture being watched, with nothing lost: the new path up
  before the old is dropped, as is designed for audio.

### Video waiting for a slow link

A group of pictures goes to each subscriber on a stream. Between the khef and each
stream is a queue with no end to it (`sdk::engine`: one per stream, filled as fast as
the pictures arrive and emptied as fast as the link takes them). A neighbour that
takes less than is sent sees its pictures fall further and further behind, and the
sender's memory grows. Sound is not at risk in the same way: it goes in datagrams,
which are dropped when they cannot go.

What is to be done about it is in the design (section 7, "When a link cannot carry its
video"): the khef at the link sheds at once, the subscriber asks for a smaller size, the
conductor routes or limits. It comes after video runs well on a good network (decided
2026-11-25), and with test suites for each rule. First of it: a limit on how long
anything may wait for one link, the group abandoned on that link when it is passed,
nothing more of the track sent there until the link has drained, and a count of each
time. Not to be mended by asking for a key frame, which is the largest thing to send.
Also to be designed then: going back up when a link recovers or a new way is given,
which needs probing and an estimate of what a link can carry above what it carries.

### Remembering each participant's delay

There is one jitter buffer and one decoder per voice received, kept by the track's alias,
which is the same for a track across the whole meeting and which every packet carries;
the plan says whose track it is. A voice silent for five seconds is forgotten, buffer and
all, and one that speaks again starts from the starting delay.

Because each voice has its own buffer and decoder and the voices are mixed, a change of
talker needs no swap: what is left of A in its buffer plays out while B's buffer fills to
its starting delay, and B joins the mix when it is ready. Nothing of A's tail is dropped,
and no decoder is handed a different voice. This is to be kept (and tested) however the
buffers are managed later.

To do: keep the delay each voice had reached after the voice is dropped, whether for
silence or because it left the loudest few, and when it comes back wait for that much
before playing, adjusting from there. A voice never heard before starts from the
defaults, never from what another voice's buffer has reached.

- Kept by track alias: one per participant and kind of sound (microphone, shared
  audio), which is the right grain, since each has its own source and may take its own
  path. Forgotten when the plan drops the track, so that an alias given out again
  brings nothing with it.
- Trusted for 30 to 60 seconds, then back to the defaults: the path may have changed.
  The case to serve is voices taking turns, where each would otherwise be learnt
  again every time round.

### A sender whose clock runs fast

The jitter buffer takes a steady surplus of frames for network jitter: its target delay
climbs (to its 500 ms ceiling, seen with a microphone delivering 8% too much through
WSLg) and it sheds the surplus only once the delay is 200 ms over the target. Real
devices differ by hundredths of a percent, where none of this shows. To do: keep the
target where it was when the lateness is a trend and not a scatter, and shed sooner.

### The statistics panel

The details slide out beside the meeting (the window grows by their width), in tabs:
Audio, Video, Network, System, and Lab (what can be changed: see below). Each is a table of the numbers as they stand, with a
total under the columns that add up (frames lost, kbit/s, key frames asked for; not a
delay or a size), a small line in each row, and under the table the lines of whichever
row is chosen (or of all of them together, where the total can be chosen), over the
last two minutes, one value a second. The history is kept by
the session and only read by the window.

- Audio: the microphone and the speaker (noise removal, what waits for the speaker,
  how long it ran dry or fell behind), and a row for each voice: delay from arriving to
  being heard, its buffer, frames lost, late and rebuilt. A voice that stops stays
  listed, with a gap in its line, until it has been silent two minutes.
- Video: a row for each size this machine offers (how many watch it, rate, pictures a
  second, time to encode, or that it is not being made), and a row for each picture shown (its size, rate,
  pictures a second, time to decode, key frames asked for).
- Network: who conducts and how many links the plan has; the meeting's wiring as a
  small map, this machine at the bottom; and this machine's links in three tables,
  from what the QUIC library counts for each connection. The links themselves: how
  each reaches its peer, the round trip beside the least it has been (the gap is
  packets queued on the way), the congestion window and how often loss slowed the
  sending. What is sent on each: the rate, what of it is other people's, the share of
  packets lost (and the rate lost now, under the pointer), and streams cut short.
  What arrives on each: the rate, what of it is passed on to others, packets and
  datagrams received, and streams cut short. A link's loss is counted by the end
  that sends, from the other's acknowledgements: the receiving end has no count of
  its own, so what is lost on the way here is not shown until each end tells the
  other what it sent. How a link reaches its peer
  is said as Local (the same network), Public (at the address of an end that is not
  behind a router) or Via routing (a router at each end, and each reached out to get
  through), with more under the pointer, and Pending until both ends have said. An
  end is behind a router when the other end sees it at an address that is none of its
  own. Only the end itself knows its own addresses (a machine may have several), so
  each says of itself, link by link, in its report, and the other takes its word:
  both then say the same of one link.
- System: the devices, and how this machine is keeping up as bars against what each
  may take (the sound thread's wait, the network's timers, coding, drawing).

Each plot has a scale down its side and says the value under the pointer.

A voice's plots stop when its sender is muted: nothing at all is sent then, and there
is nothing to measure. A sender who is only silent still sends the small packet Opus
makes every 400 ms, which keeps the voice listed and its buffer current. To decide:
whether a muted sender should send the same, for the measurements' sake.

To do:

- More in the Lab tab. It has: for sound (taking hold when a meeting is next
  started) noise removal, the jitter buffer's floor and margin, the speaker's lead;
  for pictures shown (at once) how far a size may be stretched before the next is
  asked for, the wait before changing size, the largest size to ask for, how long
  someone speaks before they are brought to the first page, how long a place on the
  floor is kept; for pictures sent (at once) which sizes are offered and at what
  rates, how often a key frame comes by itself, and how near together asked ones may
  be. Still to add: how many voices are heard at once (the conductor's to say, in
  the plan), pictures a second (the camera's), the sound's settings changed while a
  meeting runs, and keeping what was chosen from one run to the next. From the first
  drawing, later: a made-up voice or a file for a microphone, a link made worse on
  purpose, a filler track for load.
- An Events tab: the plan's changes, links made and lost, sizes changed.
- More to draw as it comes: what the microphone sends, each hop of a voice that came
  by more than one.
- How long from a frame's arrival to its being on the screen (the like of a voice's
  "heard after arriving"), with frames lost, late or let go.
- Further off (wanted, 2026-11-23): end-to-end numbers, from a camera or a microphone
  on one machine to the screen or the speaker on another. What is shown today starts
  at a frame's arrival, because two machines' clocks are not compared. Ways to get
  there: compare the clocks over the link (as the round trip is already measured), or
  measure from outside with a pattern that carries the time and a sound made at a
  known moment.

### Who conducts next

Built (2026-12-08) as the design has it (section 5, "Conductor leave, crash,
partition"): the conductor names two successors, hands over when asked, and is
followed when it is gone; two conductors in reach of each other become one.

- Tests of the control logic alone, over links the test makes and breaks: the first
  successor takes over after half a second and nobody claims after it; those further
  down the line when those ahead are gone too; a node alone, or not yet of the
  meeting, does not claim; a hand-over, and one whose heir goes first; two pieces
  with a conductor each made one; two that claimed the same term; a conductor that
  was away; a successor giving way to a better, and not often.
- Tests in the simulator: the second to join is the first successor; a hand-over
  under someone talking changes nothing but who conducts and loses no frame; the
  conductor crashes; the conductor and its successors crash together; a meeting of
  two whose conductor goes.

In the window (2026-12-09): the Network tab says who conducts and who would next,
and lists each change of conductor since this machine came in, with how it came
about: handed over, the conductor lost and another taking over, or two parts of a
meeting joined. Each node tells them apart as it takes the new conductor's plan:
lost if the one before is not in the new roster, handed over if the plan it held
said so, joined otherwise. The meeting window says, for twenty seconds, when a
conductor was lost, since that may have been heard. The Lab has "Hand over
conducting".

To build:

- Leaving: hand over, then go; three seconds at the most.
- Of two connections between the same pair the engine keeps the one the lower id
  dialled. If that one is dead and not yet noticed, the new one is closed, and the
  pair waits out the link watch (700 ms) before dialling again.
- Who dials for a piece, by network: one node for each network a piece's members are
  on, where today it is the conductor, its successors, and everyone else once.

Built (2026-12-09): the pieces of a meeting that came apart find each other (design,
section 5, "The pieces find each other").

- A test that cuts links, cuts pieces off, crashes nodes, brings new ones in, hands
  over and moves people, at random, then lets everyone connect again: the meeting
  must become one, carry a voice from one to all, stay as it is for ten seconds, and
  never close a session for a protocol error. A hundred seeds at every run of the
  tests; `PALAVER_HEAL_SEED=7` runs one and says what happens as it does, and
  `PALAVER_HEAL_SEED=1000..5000` runs many. A run that fails says its seed, all that
  happened, what every node held at the end, and how to see it again.
- The harness says who is looked for (2026-12-10): Details, Network, "Looking for
  Cy, Bo · your client keeps dialling · 1:40 left", or "your client tries once,
  others keep dialling" where it is not one of those that go on. Until leaving is
  told apart from being lost, someone who simply left is looked for as well. (It
  is, since 2026-12-14: see leaving, below.)
- Leaving (2026-12-14, design §9): a node told to leave says so in its report, stays
  as a khef while the conductor wires the meeting round it, and goes: at the edge of
  the tree half a second on, otherwise a second after the plan has no more use for
  it, three seconds at the most. A conductor hands over first. Nobody looks for it.
  In the harness, Leave (and closing the window in a meeting) lets the camera and
  the microphone go at once and shows "Handing over your connections…" with what
  that means, how long at most, and "Go now"; then the start screen, where the
  camera and the microphone stay off until a meeting is gone into or "Turn them on"
  is clicked. The random test has people leave. The waiting is the SDK's
  (`Controller::leave`), and a bot on the network leaves by it too when its time is
  up. Left to do: the test over a real network.
- Fixed cases beside it: two halves; three pieces; one cut off alone, and the
  conductor cut off alone; the conductor and both successors gone at once in a
  meeting of nine (which could leave two meetings for good); two halves that only two
  ordinary members can cross between; someone gone for good, looked for two minutes
  and no longer; both halves taking someone in while apart; and the limit, two who
  only ever heard of each other through someone now gone.
- A meeting joined again moves no voice inside either piece: the claim starts from
  the other piece's wiring as its nodes report it. Two halves, someone talking in
  each from before they can connect until long after they are one: nobody misses a
  frame of the one in their own half (five seeds; it failed on the first before).
- The random test has people begin and stop watching each other's cameras as the
  rest happens, and at the end whoever still watches must be shown a picture made
  then. (48,000 seeds clean.)
- Asking afresh is a net, and what falls into it is counted
  (`Khef::asked_afresh`). The random test fails if control or sound is asked for
  afresh even once; a neighbour that says it holds another plan is not waited for.
  The harness shows the count: Details, Network, "Requests retried: control 0 · audio 0
  · video 2", in the colour of trouble when control or audio is not 0.
- Asking and announcing were reviewed after all this (2026-12-10) and made one way
  for control, sound and pictures: design, section 12, "Asking and announcing".
  Sound and control are now asked for again when what was asked for has not come,
  as pictures already were.
- To try it by hand, or to show it (2026-12-10): some clients on one machine and
  some on another, in one meeting; take one machine's network down, watch each piece
  carry on by itself, and bring the network back. Nothing is built into the app to
  drop packets: that is not the app's work.
- The same by itself (2026-12-14): `scripts/heal-test.sh [left] [right]`, bots on two
  machines made of network namespaces, the cable to one pulled out for twelve seconds.
  In CI beside the NAT tests, and run locally the same way. Found by it, and put
  right in the next: a node whose links all crossed the cut is alone, and found those
  on its own side by dialling everyone it knew of one at a time, ten seconds for each
  that does not answer. With four on each side the cut-off side had not made a
  meeting of itself twelve seconds on. While apart it now judges too that each side
  is a meeting of its own, hearing its own voice only.
- A node with no link dials sixteen at a time (2026-12-14), entry points and then
  those of the last plan it saw: found with bots on two namespaces and the cable
  between pulled out, where four cut off together with no link between them had not
  found each other twelve seconds on. Now they are one meeting a second after the
  cut. Seen there too, before and after this, and not looked into: once the two
  sides are one meeting again every bot holds a link to every other, where each
  held two before the cut.
- Found by the random test with leaving and this together (2026-12-14): a node cut
  off just as a plan that left it out reached it, and two that joined through it
  after everyone that plan listed had gone, followed that plan for good: only a
  member claimed. Such a node now claims after five seconds with nobody the plan
  lists in reach. And a node that was leaving, with no link, asked for dials that
  are not made for ever: it looks for nobody now.
- A node has a phase (2026-12-15, design §12): Idle, Joining, In, Leaving, Left, one
  way. It came of the hang above, where dialling was kept from a node that was
  leaving by the dial itself looking at whether it was: the question belongs where
  the link went down. Now each thing that happens to a node is answered by its
  phase there, and what dials with is held only by a node that may. Not done: the
  control logic keeps its own three (a plan or none, conducting or not, leaving or
  not), which are of another kind. The harness's stage is the node's phase too
  (2026-12-15): while a session has a node, what the window shows is where the node
  stands, and a meeting nobody has answered yet says "joining…" where it counted
  the people of a meeting it was not in.
- What the random test found on the way, each fixed with a test of its own: aliases
  given in turn changed their meaning when pieces joined (now made of the track's
  name); a session closed when a track's ending crossed its refusal, or its being
  announced again, or sound's being asked for again crossed its being given up; an
  audio track refused by a neighbour that asked again meanwhile was never announced
  again; a node following a conductor that had itself stood down was never taken back
  in; a link to a node that had been cut off was closed as surplus, each time it came
  up, on the word of the report the node made before; dials that failed across a cut
  were held against the pair for good; a node planned no link closed the one it had;
  and of three requests crossing, an earlier one could take a later one's place;
  and a key frame asked for as its track was ended closed the session. Each has
  a test of its own; the seeds that showed them are not kept, for what a seed makes
  happen changes whenever the test learns something new to do.

### The map as it was

Wanted (2026-12-09): the Network tab's map shows the wiring as it is now; it should
be possible to step back through how it was, and forward again.

A version of the map is already a thing: every plan carries a stamp, its term and
its generation within the term, and the map is drawn from nothing but the plan (the
roster, the links, which of them carry sound, which sound is on its way out of, who
conducts and who would next). So the window keeps the last so many plans it took,
each with its stamp and the time, and draws whichever is chosen. To settle:

- How many to keep. A join or a move makes two or three plans (a link is made
  before sound is put on it, and taken off after), so fifty plans is perhaps
  fifteen things that happened.
- What a step is: every plan, or only those in which the map differs (a plan may
  change only what is watched, or a track's alias).
- What to say of a step: the stamp and the time, and what changed from the one
  before ("Cy joined", "Bo moved from Ana to Dee", "Ana was lost"), which is the
  same telling the list of changes of conductor already does for one kind of change.
- Names of those who have gone, which the window now remembers for that list.
- Whether the meeting window's own Map view should step back too, or only the
  small one in the details.

### A layout of one's own

Wanted (2026-12-08), to be looked into: each person lays the pictures out as they
like. Panes dragged to where they are wanted; panes that answer to what happens
(whoever speaks, a share beginning); layouts kept by name and brought back, one for
this kind of meeting and one for that. Likely a builder, so that only layouts that
work can be made. What the design has to settle:

- A layout has so many panes and a meeting any number of people: where the rest go,
  and what an empty pane shows.
- What a pane is bound to: a person by name (who will not be in every meeting), a
  part ("whoever speaks", "the share"), or the next in line.
- Panes that answer: how long a speaker holds a pane, so that it does not flicker,
  and who gives way.
- The window's size and shape: a layout kept in proportions, and what becomes of it
  in a window too small.
- What it costs: a pane's size already chooses the size of picture asked for, so a
  layout of many large panes is paid for in bandwidth. The builder could say so.
- Keeping panes from overlapping or being slivers: a grid to snap to.
- A share does not exist yet (phase 5).

### Two people with the same name

Wanted (2026-11-28), for when the roster is worked on: two who join under one name
are told apart wherever names are shown, by something added to the name that each
machine works out alike, such as a Greek letter in the order they joined ("Nathan α",
"Nathan β"). The first of a name might keep it bare until a second comes. Today they
are shown alike, and the details' tables, which choose a row by its name, cannot
tell their voices or links apart.

### Turning the camera off

Done (2026-11-30) in a meeting: a button stops sending this machine's picture, as
Mute stops its voice. The camera's sizes are withdrawn from what the node offers, so
the plan drops the tracks, everyone's tile for this person becomes their initials,
and nothing is coded; turned on again, the sizes are offered again. The camera itself
is let go while it is off, so that its light goes out, and opened again (without
holding the window up) when it is turned on. The self view says the camera is off.
The start screen (2026-12-01) shows the camera beside the form, as the others will
see it, with the same button, and a Mute that the meeting is come into with: so
the camera is on when the program starts only where its picture is shown, and can
be turned off before any meeting.

### Choosing devices, and remembering them

Agreed 2026-12-01, to build in this order, each by itself:
1. A chooser for the camera, on the start screen and in a meeting. Done
   (2026-12-01): cameras are chosen by name (the first of a name, where two have
   it), and a camera whose pictures are another size has the meeting told, its
   pictures let go for the moment until the plan has sizes for them. The list is
   read when the program starts and when a camera opens; one plugged in while the
   program runs is not yet seen until then. A moving pattern is among the
   choices, and is there to choose where the camera would not open (a second
   copy of the program on one machine, say).
2. Choosers for the microphone and the speaker, with the system's default as a choice,
   and a sound to try the speaker by. Done (2026-12-02): both are chosen by name on
   the start screen and in the details. In a meeting the sound is stopped and
   started again on what was chosen, with a moment of silence; a device chosen that
   will not open (unplugged since) gives way to the system's own. The system's
   default is marked "(default)" among those listed, with no line of its own:
   choosing it follows the system, whichever it has when the sound starts. It is
   not yet followed when the system's choice changes while sound is running. The lists are read
   when the program starts. In the details the microphone has its meter and what is
   said of it, as on the start screen; the meter moves while muted, and whether
   the meeting hears it is said there either way, so that a microphone can be tried without the meeting hearing it. A
   camera chosen in the details has one's own picture shown, unasked.
3. A settings file, so that the name, the devices and whether one comes in muted or
   without a picture are kept from one run to the next. In the place each system
   keeps such things for a user on one machine: `%LOCALAPPDATA%\Palaver` on Windows,
   `~/Library/Application Support/Palaver` on macOS, `$XDG_CONFIG_HOME/palaver` (or
   `~/.config/palaver`) on Linux. Done (2026-12-02): `settings.txt` there, a few
   `key = value` lines, written whenever one of them changes (a name, when its
   field is left). A device kept that
   is not there at the next run (unplugged, say) is passed over and stays kept,
   to be used again when it is back. A camera kept is opened without the system's
   first being opened before it, and none is opened where one came in with it off.
   What the command line says comes first and, of the camera, is not kept
   (`--pattern`, `--no-camera`); `--settings <path>` keeps another file, so that
   two copies of the program on one machine need not share one, and
   `--no-settings` keeps nothing. For trying many at once on one machine
   (2026-12-06): `--go` goes in without a click, joining by the ticket in the file
   or starting a meeting where there is none; and on Windows the window lets go of
   a console that was opened for it alone (`palaver-console`, the third crate with
   unsafe code), keeping one it shares with a command prompt. What the Lab tab changes is kept there too (as
   `lab <name> = <value>` lines, only for what is not as usual), so that a setting
   being tried need not be set again at each run. Because it is easily forgotten,
   the tab is marked ("Lab •") while anything in it is not as usual, and "Back to
   the usual" undoes it. What the command line tunes the sound to (`--floor`,
   `--margin`, `--lead`, `--noise`) is for that run alone. The Lab is in reach
   from the start screen too, by itself beside it: some of it takes hold only
   when a meeting is started.
In a meeting the choosers stand in the details' System tab, each kind folded shut
under a heading that says what is in use.

Muting someone else (their microphone or camera, by a host) is for much later, with
the rest of moderation in phase 5: it has to be enforced at the publisher's khef and
upstream, not asked of the publisher's goodwill.

### A meeting that grows as a chain

Seen 2026-11-28 in a meeting of four: sound's tree was a line, first joiner to second
to third to fourth, where a star round the conductor would be one hop shorter for
most. Each had joined by the ticket in the file the app keeps, which every window
then rewrote with a ticket that put itself first: so each was let in by the one
before. (The file is now written only by whoever starts the meeting, so that everyone
comes in through that one; the rule is as it was.) The wiring rule does this by
design for now: it changes as little as possible, and it prefers a link that is
already up (the joiner's link to whoever let it in) to a place nearer the root.
Every hop adds a little delay to a voice, and all of a far node's pictures cross
every link between. To weigh when plans are scored (phase 3): depth against
disturbing what flows, and moving a node nearer the root once its other links are up.

### The link graph in place of the tree

Agreed 2026-12-19 (design section 6): one graph with loops, sound flooded over it,
pictures routed through it, nobody in the middle. In steps, each of which leaves
everything working:

1. The rule that makes the graph, `topology::graph`, beside the tree's rule and not
   in use. (Done.)
2. The khef and the node take a plan whose sound links close loops: every listener
   hears each speaker once, pictures take the shortest way. Counters of what a khef
   passes on for others, apart from what is its own client's. The conductor still
   makes trees. (Done: both took such a plan as they were; the tests are the
   simulator's, of a meeting wired by `topology::wire_graph`.)
3. The conductor makes the graph. The tree's rule goes, with its cap, the moving of a
   newcomer, and the Lab's "Move someone" and "Rebalance"; in their place "Rewire a
   link". (Done. With it: the control logic rests between a poll that found nothing
   to do and the next thing put to it, since a denser graph brings each report by
   more ways; and a way for pictures is kept while it is still among the shortest.)
   (Since, 2026-12-22: "Wire afresh" beside it. Each plan is drawn from the graph of
   the last and keeps what it can, so a meeting rewired by hand, or grown as people
   came and went, stays in a shape the rule would not choose today; this has the
   conductor draw the next from nothing, links added before any is given up.)
3a. What the app shows of it. (Done: what came twice is told apart for sound, where
   it is by design, and pictures; each link in the Lab's network page says how much
   of what it sends is passed on for others, and the bot prints the same; and
   `scripts/lost-test.sh` kills the bot that conducts and then another, over a real
   network stack, and checks that nobody who stays stops hearing. The Map needed
   nothing: it already drew every link sound travels by, and the shortest way.)
3b. Sound sent a couple of times, not by every link: each node has two neighbours it
   takes each speaker's sound from, the one on its shortest way to the speaker and the
   one on its shortest way that avoids the first, and asks them for it. Halves what
   flooding costs; weighed against the Lab's figures from 3a first.
4. Leaving made simple: whoever leaves goes once it has said so. (Done, for whoever
   nothing crosses: its neighbours are joined without it and nobody takes pictures
   through it. The rest wait for the plan that leaves them out, as before. The
   retiring links stay: a link the graph gives up is kept up until the new ones
   carry, which is what lets pictures that crossed it turn without loss.)
5. The ceiling in the plan: kept by whoever conducts next, changed from the Lab on
   whoever conducts, links added before any is given up. (Done: the plan's
   `link_ceiling`, between 2 and 12; the Lab's "Links each, at most", one fewer or
   one more at a press.)
6. Each link's bit rates in the reports (this node's own and what it passes on for
   others), with what the node can upload (set by hand at first); and the Lab's
   network page showing the least, most and mean of the last minute for every link
   of the meeting, on any client. (Done. Each node keeps its own minute, a second at
   a time, and tells it with whatever report it has another reason to send: the
   figures move all the time and are never themselves a reason, since a report goes
   round the whole meeting. So what others say is up to half a minute old. What a
   node can upload is set in the Lab, a step at a time, and nothing is done with it
   yet.)
7. The ways pictures take, made seen and turned by hand (agreed 2026-12-20, before
   anything refuses). The Lab's Video tab says where this machine's camera goes, by
   which neighbour each picture it watches comes, and what it passes on for others;
   and "Another way" has one person's pictures taken by another neighbour as near to
   them, the old way carrying until the new does. (Done. Not yet how much each
   track carries: only each neighbour's whole is counted.)
8. A word between neighbours that goes no farther: how much room a khef has (plenty,
   some, none) and whether it wants something taken elsewhere. Sent on the link when
   it changes, in a message of its own, and not flooded: only whoever is linked to a
   khef can ask it for anything, so only they need to know, and a report goes round
   the whole meeting. The reports keep the minute's figures for the Lab. The same word
   carries, for each track sent over the link, the way it comes (step 9).
   (Done, of the room: a track of its own beside the plan and the reports, which the
   khef does not flood; the room is made of what was sent over the last three seconds
   against the upload limit, with a tenth between saying more and saying less again;
   the Lab's network page says what each neighbour says, and the Lab what this
   machine does. Nothing acts on it yet. Wanting something taken elsewhere comes
   with step 10 and the ways with step 9: a reader passes over what it does not
   know, so the word grows without anyone being left behind.)
9. Whoever is asked for a track may say no. A khef asked for a track over a link
   refuses when that link, or what is left of its upload, has no room. Whoever asked
   tries another neighbour among the nearest to the camera, then a longer way, then
   says so to the app. So a camera with little upload sends its large size once, to
   one neighbour, who passes it to the others. A camera stops offering a size only
   when it cannot send it even once.
   - Each khef knows the whole way a track comes to it, back to the camera, and keeps
     it so: the answer to its request says the way, and whoever it takes the track
     from says so again, by the word of step 8, whenever that way changes, which it
     then tells those it sends the track to. A khef refuses a request for a track
     from anyone on the way that track comes to it. That is what keeps a track from
     coming round to itself. (First thought of as a list in the request of who it
     had passed through, with the way given once in the answer. Neither holds once
     a khef in the middle turns, by hand or because it is short: those behind it
     would go on believing the old way, the map would draw it, and a khef asked by
     one that is, unknown to it, on its own way would say yes.)
     (Done, of knowing the way: the word of step 8 carries it for each track sent
     over the link, each khef adds itself and tells those behind it when it changes,
     the Video tab says the whole way of each picture watched and the map draws it.
     Then the refusing (done): a khef with no room, or made to refuse from the Lab,
     says no to a request for what it does not send already, with a reason of this
     profile's own; its own camera it still sends to the first who asks. A khef
     says no likewise to whoever a track comes to it through, and "ask again in a
     moment" while it does not yet know the way or who asks; and a khef told a way
     that passes through itself lets that way go, which is what breaks a ring
     that several closed at one moment. Whoever is told no asks another neighbour
     as near, and when all those have said no, one that is no nearer, with room
     before without and the nearest first; that way round is kept while it
     holds. A no is forgotten after ten seconds. Not yet: telling the app when
     nobody will send a track (step 11), and the most hops in the plan.)
   - No count of hops is kept by default: a longer way that holds is better than a
     shorter that does not, sound does not go by these ways, and a khef that takes
     a request only with room to spare is limit enough to what a long way costs
     others in upload. The plan can still name a most (nought, for none), changed
     from the Lab, should the figures show long ways eating what room there is.
   - The map then draws the way a picture in truth comes, all of it: today only the
     neighbour it is taken from is known, and the rest is drawn as the shortest.
   - The Lab: "Refuse new pictures here", whatever the limit says.
10. A khef that said yes and then runs short pushes: by the word of step 8 it asks
   one neighbour to take something elsewhere, others' tracks before its own
   camera's, the largest first, goes on sending until that is done, and waits to see
   what it did before asking another. It is the one that is short that chooses,
   because only it sees its whole upload and its limit: those it sends to each see
   their own link, would all see trouble at once, and would all leave at once. A
   khef takes new requests only with room to spare and pushes only when it is over:
   two marks, so that it does not swing. The Lab: "Push one away"; and the upload
   limit, set under what is being sent, then moves pictures.
   (Done, and not as first thought. The one that is short says how much, and
   whoever takes from it chooses what: the word of step 8 carries, for the link it
   is sent on, how much more could be sent there in bit/s, and below nought how much
   less is to be. Nought or less, and a request for something new is refused;
   below nought, whoever is told takes one person's pictures by another neighbour
   that has something spare and does not take them from it, the old way carrying
   until the new does, and another four seconds later while less is still asked.
   Neighbours told at one moment wait different parts of two seconds first, and one
   of two that would each turn to the other stays. More than nought steers nothing:
   a way is not left because another has more room. The most a khef can send is the
   lower of the upload limit and what it was found to carry: signs on a link that
   it carries no more (the transport slowed for loss, or the round trip a tenth of a
   second over its least) for two seconds of three hold that link to what it
   carried, and for three to 85 hundredths of it; on every link at once, the khef
   as a whole. What was found is forgotten after half a minute without a sign. Over
   a limit in all, the excess is shared among the links as each carries pictures.
   The Network page says what is told each way, link by link, what was found, and
   how often pictures were moved. Not yet: finding what more could be carried before
   it is tried, by sending filler; and a relay passing on downstream that it is
   short.)
11. What the app is told, and what it does. For each track it asked for, the node
   says whether it comes and which sizes of that camera can be had now; what to do
   is the app's: a size down, somebody else shown in its place, or the avatar. The
   app ranks what it watches, so that whoever speaks and a shared screen keep their
   size and the rest give way first. A size down is built first.
12. Whoever watches looks for a better way from time to time, as well: for a khef
   that says nothing, or a link that has got worse by itself. Only for a clear gain,
   each track seldom, and not everyone in the same second. Asked first of the
   neighbour with most room.
13. How many links each is given follows what its links have carried over the last
   minute or so against what it can upload: added to quickly, taken from slowly. The
   graph does not change as speakers take turns; the ways for pictures do.
14. Sound and picture together. Nothing keeps them so today: sound is played from
   its buffer and a picture shown as it comes, and a longer way for pictures puts
   them further behind. First measured: each frame of a picture carries the number
   of the frame of sound its sender had come to, and the Lab says how far each
   person's picture is behind their voice. Then held together: sound is kept back
   to meet the picture, by no more than a tenth of a second or so, and past that
   the picture is let fall behind, since sound kept back is a conversation slowed.

After those: measuring what a node can upload instead of being told; links made for
what happens in a meeting (those who talk most brought near each other, whoever shares
a screen brought near everyone); and whether, once sound floods, a meeting put together
again still leaves every bot linked to every other.

To weigh, now that step 3 is in: control traffic. Every report and plan goes round by
every link, and a graph has two or three times a tree's links; a meeting also makes
about two plans for each join where it made one, and a node reports at each link that
comes up. Forty forming in the simulator send some seventy thousand control objects,
most of them copies dropped on arrival. It is small beside sound and pictures, but it
is what made the simulator four times slower for large meetings, and it grows with
the square of the meeting. Reports could go by the two-ways rule of 3b as well.
(The simulator's large meeting is of thirty until then: forty took two seconds and
timed out on the machines that check every change.)
To be taken up together with 3b; and how many ways each thing goes by could be
something an administrator sets, trading upload against quality and against how
much can be lost before anyone notices.

Also to weigh: where everyone is linked to everyone, a frame of sound
still goes round. Each node passes it to every link but the one it came by, though
all of them had it from the speaker: in a meeting of six, twenty-five sendings where
five would do. A node knows from the plan whose sound a frame is and who is linked
to them, and could leave those out; against that, a copy by a second way is what
covers a link that drops packets.

Also to weigh then: the rule stops adding links once nobody is farther than the
target, so a meeting just over the size that links everyone to everyone has few links
(seven at ceiling five: sixteen links where twenty-one would link all). Fewer links are
fewer copies of sound and more passing on of pictures. For the same reason a
ceiling raised from the Lab adds links only where the target asks for them: six
at three links each are within two of each other, as they are at four, so nothing
changes until five links everyone to everyone.

### What stands for someone whose camera is off

To settle when video comes: what a tile shows for a participant with no picture (camera
off, or none sent to this node). Candidates: the name, initials on a disc as in the
circle today, an icon, a picture the participant chose. A chosen picture has to be
carried to everyone, which the others do not.

### Bots that say words

For manual testing by ear, a bot that says something recognisable ("alpha, alpha, alpha")
rather than a tone with a rhythm, so a person listening can tell bots apart and hear
clipping. Needs recorded or synthesised speech as a source.

### More languages than one

Asked 2026-12-22: to look into whether the app is set up to be shown in other languages,
and what is missing. Not looked into yet. What is known going in: nearly every word the
app shows is in one file (`apps/harness/src/words.rs`), which is the right start; but
they are fixed strings and sentences put together in code in English order, with English
plurals and lists; the font carries Latin letters and few signs; nothing chooses a
language, formats a number or a time by place, or lays out from right to left; and the
tests look things up by their English words.

### Post-mortem debugging of packet flows

Someone says "I couldn't hear Carol for ten seconds around 10:03". With no server, the only
evidence is what each node kept. We need to be able to work out, afterwards and from the
nodes' own records, where the packets went and where they stopped. Much of what decides a
packet's fate is dynamic, so the records must let it be reconstructed:

- **Alias to track, over time.** Aliases are assigned by the conductor and change with the
  plan. A packet-level record is only readable alongside the plan that was in force.
- **The path, over time.** Which tree or route a track took under each plan generation, and
  when each node applied each plan (nodes apply a plan at different moments).
- **Per hop, per track**: received, forwarded, and dropped with the reason (not selected by
  top-N, unknown alias, duplicate, late, queue full, stream reset, link down).
- **Top-N decisions**: who was selected on each link and when it changed.
- **Link history**: up, down, silent, fillers; and the roster's view of it, with holds.
- **At the receiver**: what the jitter buffer did (rebuilt, concealed, skipped, held) and
  what the decoder was given.
- **The control plane's own traffic**: which reports and plans arrived where and when.

Questions to settle:

- **Clocks.** Nodes share no clock. How are records from several nodes lined up: offsets
  measured between neighbours, or a common reference carried in reports?
- **Joining several nodes' records** into one account of the meeting, with redaction
  intact: the same participant must be the same token in every node's bundle, without the
  token revealing who it is.
- **Cost.** What can be kept always (counters, changes of state) and what only on demand
  or for the last few minutes (per-packet records); no media payload, ever.
- **One format** for the simulator's trace and a real node's, so the same tool reads both
  and a real failure can be replayed in the simulator.
- **Who can collect it.** A participant can export their own node's bundle; whether a host
  can ask others for theirs, and what consent that needs.

## Sequencing notes

- Headless before GUI in every phase.
- Phase 3 holds the novel risk, so it precedes real discovery; if the transport spike shows
  first-contact NAT traversal is bad, pull discovery forward.
- Windows and macOS build in CI from phase 0; real-device media is validated on the Windows host
  and the MacBook.
