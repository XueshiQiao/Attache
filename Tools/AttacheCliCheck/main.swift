// What attache-cli prints, read the way the app reads it, and the rules the
// app applies before it asks attache-cli to press anything.
//
//   swiftc -O -o /tmp/attachecliccheck Attache/Agents/AttacheCliProtocol.swift \
//     Attache/Agents/AgentChatModel.swift Attache/Agents/AttacheCliLink.swift \
//     Attache/Agents/HostAgents.swift Attache/Agents/AttacheCliInstaller.swift \
//     Attache/Agents/Projects.swift \
//     Attache/Tmux/TmuxTransport.swift Attache/Tmux/TmuxSocket.swift \
//     Attache/Tmux/PipeRead.swift Tools/AttacheCliCheck/main.swift
//   /tmp/attachecliccheck
//
// The shapes are attache-cli 0.2.0's (`cli/README.md`); the phone's reader
// (`AttacheCliTest.kt`) checks the same lines.

import Foundation

var failures = 0
var cases = 0
func check(_ ok: Bool, _ what: String, file: StaticString = #file, line: UInt = #line) {
    cases += 1
    if !ok {
        failures += 1
        print("FAIL \(what) (line \(line))")
    }
}

func object(_ s: String) -> [String: Any] { AttacheCliProtocol.object(s)! }

MainActor.assumeIsolated {
    // Agents, sorted the way the list shows them: needs you first, newest first.
    let rows = AgentRow.parse([
        object(#"{"pane":"%1","window":"@1","kind":"claude","state":"idle","since":5}"#),
        object(#"{"pane":"%2","window":"@1","kind":"claude","state":"needs_you","since":1}"#),
        object(#"{"pane":"%3","window":"@2","kind":"agy","state":"working","since":9,"transcript":"/x/t.jsonl"}"#),
        object(#"{"pane":"%4","window":"@2","kind":"codex","state":"unknown"}"#),
        object(#"{"pane":"nope","kind":"claude","state":"idle"}"#),
    ])
    check(rows.map(\.pane) == ["%2", "%3", "%1", "%4"], "agents sort by phase then newest, bad pane ids dropped")
    check(rows.last?.phase == .idle, "`unknown` reads as idle")
    check(rows[1].isFollowed && !rows[3].isFollowed, "claude and agy are followed, codex is not")
    check(rows.last?.isUnknown == true && rows[2].isUnknown == false, "`unknown` stays apart from idle")
    let idleFirst = AgentRow.parse([
        object(#"{"pane":"%5","window":"@3","kind":"codex","state":"unknown"}"#),
        object(#"{"pane":"%6","window":"@3","kind":"claude","state":"idle"}"#),
    ])
    check(idleFirst.map(\.pane) == ["%6", "%5"], "a known idle speaks for the window before an unknown one")

    // Seen: only a Done agent, and only with a conversation that is a plain id.
    let seen = AgentRow.parse([
        object(#"{"pane":"%1","window":"@1","kind":"claude","state":"done","conversation":"c94cb7d8-1e11"}"#),
        object(#"{"pane":"%2","window":"@1","kind":"claude","state":"idle","conversation":"abc"}"#),
        object(#"{"pane":"%3","window":"@1","kind":"claude","state":"done"}"#),
        object(#"{"pane":"%4","window":"@1","kind":"claude","state":"done","conversation":"../etc"}"#),
    ])
    check(seen.map(\.seenArguments) == [["seen", "claude", "c94cb7d8-1e11"], nil, nil, nil],
          "seen is asked only for a Done agent with a plain conversation id")

    // The screen. A fingerprint that is not attache-cli's shape is no
    // fingerprint, and a menu without one cannot be answered.
    let menu = ScreenReading(object(#"{"prompt":false,"approval":{"subject":["Bash command"],"question":"Proceed?","fingerprint":"0123456789abcdef","options":[{"number":1,"label":"Yes","risk":null},{"number":2,"label":"Yes, always","risk":"stops asking"}]},"panel":null,"panel_fingerprint":null,"activity":null}"#))
    check(menu.approval?.options.map(\.number) == [1, 2], "a menu's options")
    check(menu.approval?.options[1].risk == "stops asking", "a risky answer says why")
    check(ScreenReading(object(#"{"approval":{"fingerprint":"XYZ","options":[{"number":1,"label":"Yes"}]}}"#)).approval == nil,
          "a menu with a malformed fingerprint is no menu")
    let panel = ScreenReading(object(#"{"prompt":false,"panel":["Usage","Esc to exit"],"panel_fingerprint":"00000000000000ff"}"#))
    check(panel.panel == ["Usage", "Esc to exit"] && panel.panelFingerprint == "00000000000000ff", "a panel and its fingerprint")
    let working = ScreenReading(object(#"{"prompt":true,"activity":{"verb":"Pondering…","detail":"2m 4s"}}"#))
    check(working.activity == AgentActivity(verb: "Pondering…", detail: "2m 4s"), "the working line")
    check(ScreenReading(object(#"{"prompt":true,"suggestion":"看到了"}"#)).suggestion == "看到了", "Claude's suggestion is read")
    check(ScreenReading(object(#"{"prompt":true,"suggestion":"  "}"#)).suggestion == nil
          && ScreenReading(object(#"{"prompt":true,"suggestion":null}"#)).suggestion == nil
          && working.suggestion == nil, "a blank, null or missing suggestion is none")
    let plan = PlanStep.list(object(#"{"t":"plan","steps":[{"title":"Scaffold","status":"done"},{"title":"Ship","status":"in_progress"},{"title":"","status":"pending"},{"title":"Test"}]}"#))
    check(plan == [PlanStep(title: "Scaffold", status: "done"), PlanStep(title: "Ship", status: "in_progress"),
                   PlanStep(title: "Test", status: "pending")],
          "a plan reads its steps in order, drops an untitled one, and a missing status is pending")
    check(PlanStep.list(object(#"{"t":"plan","steps":[]}"#)).isEmpty, "an empty plan is no plan")

    // Keys: each names its screen, Enter on a panel only with the panel's
    // fingerprint, Esc only to stop a turn.
    typealias C = AttacheCliInput.Condition
    check(AttacheCliInput.isAllowed(key: "2", for: .approval(fingerprint: "0123456789abcdef")), "a digit on a menu")
    check(!AttacheCliInput.isAllowed(key: "Enter", for: .approval(fingerprint: "0123456789abcdef")), "no Enter after a digit")
    check(!AttacheCliInput.isAllowed(key: "9", for: .approval(fingerprint: "0123456789abcdef")), "only 1-8")
    check(!AttacheCliInput.isAllowed(key: "Enter", for: .panel(fingerprint: nil)), "Enter on a panel names it")
    check(AttacheCliInput.isAllowed(key: "Enter", for: .panel(fingerprint: "00000000000000ff")), "Enter on that panel")
    check(AttacheCliInput.isAllowed(key: "Tab", for: .panel(fingerprint: nil)), "Tab moves within a panel")
    check(!AttacheCliInput.isAllowed(key: "Tab", for: .working), "only Esc stops a turn")
    check(C.panel(fingerprint: "00000000000000ff").word == "panel:00000000000000ff" && C.working.word == "working",
          "conditions as attache-cli reads them")

    // What `input` answered. Nothing printed is nothing sent.
    check(AttacheCliInput.Result(lines: [#"{"sent":true}"#]) == .init(sent: true, why: nil), "sent")
    check(AttacheCliInput.Result(lines: [#"{"sent":false,"why":"panel_closed"}"#]).why == "panel_closed", "refused")
    check(AttacheCliInput.Result(lines: []) == .init(sent: false, why: "unreachable"), "nothing printed")
    check(AttacheCliInput.Result(lines: nil) == .init(sent: false, why: "unreachable"), "could not run")
    check(AttacheCliInput.Result(sent: false, why: "enter_withheld").refusal.contains("the text is in the box"),
          "a withheld Enter says where the text went")

    // Rows. An unknown type is skipped, not an error: attache-cli may add one.
    let tool = ChatRow(object(#"{"type":"tool","key":"a-0","name":"Edit","summary":"a.kt","detail":"/x/a.kt","result":null,"error":false,"diff":[["-","val x = 1"],["+","val x = 2"],["…",""]]}"#))
    if case .tool(_, let name, _, _, let result, _, let diff)? = tool {
        check(name == "Edit" && result == nil && diff.map(\.mark) == ["-", "+", "…"], "a tool step and its diff")
    } else {
        check(false, "a tool step")
    }
    check(ChatRow(object(#"{"type":"future-kind","key":"z"}"#)) == nil, "an unknown row")
    // Narration is its own row, and says what it says the way a reply does.
    let narration = ChatRow(object(#"{"type":"narration","key":"n-1","text":"Built; now the fonts."}"#))
    check(narration == .narration(key: "n-1", text: "Built; now the fonts.") && narration?.said == "Built; now the fonts.",
          "a narration row")
    check(ChatRow(object(#"{"type":"thinking","key":"t","text":"x"}"#))?.said == nil, "thinking is not said")

    // `from` counts every row attache-cli sent, the unreadable ones too: an
    // unknown row in the middle must not shift what a later update replaces.
    do {
        let first = [object(#"{"type":"user","key":"u","text":"hi"}"#),
                     object(#"{"type":"future-kind","key":"f"}"#),
                     object(#"{"type":"agent","key":"a","text":"one"}"#)]
        var rows = AgentChatModel.splice([], from: 0, items: first, fresh: true)
        rows = AgentChatModel.splice(rows, from: 2, items: [object(#"{"type":"agent","key":"a","text":"one, two"}"#)],
                                     fresh: false)
        check(rows.compactMap { $0 } == [.user(key: "u", text: "hi", queued: false), .agent(key: "a", text: "one, two")],
              "an unknown row keeps its place for the next update")
    }
    check(ChatRow(object(#"{"type":"user","key":"","text":"x"}"#)) == nil, "a row without a key")

    // A sent message is confirmed only by a prompt after the row it was
    // sent after: a second `/context` is not confirmed by the first.
    let earlier: [ChatRow] = [.user(key: "u1", text: "/context", queued: false), .agent(key: "a1", text: "ok")]
    let sent = PendingMessage(id: 1, text: "/context", sentAt: Date(), anchorKey: "a1")
    check(!sent.isConfirmed(by: earlier), "an earlier identical prompt does not confirm")
    check(sent.isConfirmed(by: earlier + [.user(key: "u2", text: "/context", queued: false)]), "a later one does")

    // Typed `/new`, then a prompt: Claude wrote the command down as `/clear`
    // in a new transcript, and the `/new` stayed under everything after it.
    let new = PendingMessage(id: 1, text: "/new", sentAt: Date(), anchorKey: "old-a9")
    let prompt = PendingMessage(id: 2, text: "look at this", sentAt: Date(), anchorKey: "c1")
    let cleared: [ChatRow] = [.user(key: "c1", text: "/clear", queued: false)]
    check(new.isConfirmed(by: cleared), "a command written down under another name is confirmed")
    check(!new.isConfirmed(by: [.agent(key: "a1", text: "ok")]), "a reply does not confirm a command")
    check(!prompt.isConfirmed(by: cleared + [.user(key: "u2", text: "/compact", queued: false)]),
          "a plain message is still matched by its words only")
    let lost = PendingMessage(id: 1, text: "worded one way", sentAt: Date(), anchorKey: "a1")
    let second = PendingMessage(id: 2, text: "second", sentAt: Date(), anchorKey: "a1")
    let third = PendingMessage(id: 3, text: "third", sentAt: Date(), anchorKey: "a1")
    check(PendingMessage.unconfirmed([lost, second, third],
                                     by: [.agent(key: "a1", text: "ok"), .user(key: "u2", text: "second", queued: false)])
          .map(\.id) == [3],
          "a message sent before one the transcript showed is dropped with it")

    check(AgentChatModel.isFollowable("/Users/j/.claude/projects/x/s.jsonl"), "a transcript path")
    check(!AgentChatModel.isFollowable("x.jsonl") && !AgentChatModel.isFollowable("/x/s.jsonl\n"),
          "relative paths and control characters never reach a command line")

    // JSON lines split anywhere, including inside a character.
    var lines = JSONLines()
    let bytes = Data("{\"t\":\"items\",\"text\":\"中文\"}\n{\"t\":\"status\"}\n".utf8)
    let cut = Data("{\"t\":\"items\",\"text\":\"中".utf8).count - 1
    check(lines.feed(bytes.prefix(cut)).isEmpty, "half a line is no line")
    check(lines.feed(bytes.suffix(from: cut)) == ["{\"t\":\"items\",\"text\":\"中文\"}", "{\"t\":\"status\"}"],
          "the rest arrives whole")

    // Projects. Only ids reach a command line as themselves; the folder
    // and the command, which are free text, go base64-encoded.
    let draft = ProjectDraft(name: "it's", path: "~/Code/x y", command: "cyolo; echo '$1'")
    check(ProjectCommands.save(id: nil, draft)
            == ["project", "save", "--name", "aXQncw==", "--path", "fi9Db2RlL3ggeQ==",
                "--command", "Y3lvbG87IGVjaG8gJyQxJw=="], "a save carries text as base64")
    check(ProjectCommands.save(id: nil, ProjectDraft(name: "n", path: "/p", command: ""))?.last == "=",
          "an empty command is still a word: ssh would drop an empty one")
    check(ProjectCommands.save(id: "3f9a1c0e", draft)?.prefix(4) == ["project", "save", "--id", "3f9a1c0e"],
          "an edit names the project")
    check(ProjectCommands.save(id: "a b", draft) == nil && ProjectCommands.remove(id: "x;rm") == nil,
          "an id that is not one never reaches a command line")
    check(ProjectCommands.open(id: "3f9a1c0e", session: "$12") == ["project", "open", "3f9a1c0e", "--session", "$12"],
          "open names the session by id")
    check(ProjectCommands.open(id: "3f9a1c0e", session: "Dev") == nil
            && ProjectCommands.open(id: "3f9a1c0e", session: "$1 ") == nil
            && ProjectCommands.open(id: "3f9a1c0e", session: "@1") == nil, "and by nothing else")
    check(ProjectCommands.draft(window: "@7") == ["project", "draft", "@7"]
            && ProjectCommands.draft(window: "$7") == nil, "a draft names a window by id")

    let listed = SavedProject.parse([
        #"{"id":"3f9a1c0e","name":"Paw","path":"~/p","command":"cyolo","exists":true}"#,
        #"{"id":"x0123","name":"Gone","path":"/gone","command":"","exists":false}"#,
        #"{"id":"bad id","name":"N","path":"/p"}"#, "not json",
    ])
    check(listed.map(\.id) == ["3f9a1c0e", "x0123"] && listed[0].command == "cyolo" && !listed[1].exists,
          "the list reads, and a row with an unusable id is left out")

    check(ProjectCommands.setCommands(["cyolo", "gemini"]) == ["project", "commands", "--set", "Y3lvbG8KZ2VtaW5p"]
            && ProjectCommands.setCommands([]).last == "=", "the commands list goes one a line, base64")
    check(ProjectCommands.commands(in: [#"{"id":"a","name":"n","path":"/p"}"#, #"{"commands":["cyolo","gemini"]}"#])
            == ["cyolo", "gemini"], "the list that ends `projects` reads")
    check(ProjectCommands.commands(in: [#"{"commands":false,"why":"x"}"#]) == nil
            && ProjectCommands.commands(in: ["Usage:"]) == nil, "a refusal and an older attache-cli hold no list")

    // A whole answer ends with the commands line; one without it (an ssh
    // that dropped, an attache-cli that failed: both print nothing) is not
    // "no projects", and must not replace the list the app holds.
    check(ProjectCommands.last([#"{"id":"a","name":"n","path":"/p"}"#, #"{"commands":["x"],"commands_why":"w"}"#])?["commands_why"] as? String == "w",
          "the last line is read, with why the list cannot be edited")
    check(ProjectCommands.last([]) == nil && ProjectCommands.last([#"{"id":"a","name":"n","path":"/p"}"#]) == nil,
          "an empty answer, or one cut short, is not a list")

    // A save is followed by a kill when the person asked for one, so only an
    // answer that says it happened counts as one.
    func saved(_ lines: [String]?) -> Bool {
        if case .success = ProjectCommands.answer(lines, flag: "saved") { return true }
        return false
    }
    check(saved([#"{"id":"a","saved":true}"#]), "saved")
    check(!saved([#"{"saved":false,"why":"the name is empty"}"#]), "refused")
    check(!saved(nil) && !saved([]) && !saved(["Usage:"]) && !saved([#"{"removed":true}"#]),
          "no answer, an older attache-cli, and another command's answer are not a save")
    if case .failure(let failure) = ProjectCommands.answer([#"{"saved":false,"why":"the name is empty"}"#], flag: "saved") {
        check(failure.message == "the name is empty", "the reason is attache-cli's own")
    } else {
        check(false, "a refusal carries its reason")
    }
}

// MARK: - Mermaid

do {
    // The smallest thing `answer` takes for a picture: a PNG signature.
    let png = Data([0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3])
    let b64 = png.base64EncodedString()
    check(MermaidCommand.answer([#"{"mermaid":true,"width":320.5,"height":200,"scale":2,"png":"\#(b64)"}"#])
        == .picture(png, width: 320.5, height: 200), "a drawn diagram is its PNG and its size in points")
    check(MermaidCommand.answer([#"{"mermaid":false,"why":"no Mermaid diagram in this source"}"#])
        == .refused("no Mermaid diagram in this source"), "a refusal carries attache-cli's reason")
    // The distinction the type exists for: none of these says anything about
    // the source, so none may be kept as "this diagram cannot be drawn".
    check(MermaidCommand.answer(nil) == .unanswered, "a command that could not run is no answer")
    check(MermaidCommand.answer([]) == .unanswered, "an attache-cli from before `mermaid` prints no line")
    check(MermaidCommand.answer(["Usage:", #"{"saved":true}"#]) == .unanswered, "another command's answer is no answer")
    check(MermaidCommand.answer([#"{"mermaid":true,"width":10,"height":10}"#]) == .unanswered, "drawn with no picture is no answer")
    check(MermaidCommand.answer([#"{"mermaid":true,"width":10,"height":10,"path":"/tmp/x.png"}"#]) == .unanswered,
          "a path, which is the phone's answer, is not a picture here")
    check(MermaidCommand.answer([#"{"mermaid":true,"width":10,"height":10,"png":"aGVsbG8="}"#]) == .unanswered,
          "bytes that are not a PNG are no answer")
    check(MermaidCommand.answer([#"{"mermaid":true,"width":0,"height":10,"png":"\#(b64)"}"#]) == .unanswered
        && MermaidCommand.answer([#"{"mermaid":true,"height":10,"png":"\#(b64)"}"#]) == .unanswered
        && MermaidCommand.answer([#"{"mermaid":true,"width":1e9,"height":10,"png":"\#(b64)"}"#]) == .unanswered,
          "a picture with no sane size is no answer")
    check(MermaidCommand.answer(["noise", #"{"mermaid":false,"why":"the renderer failed on this diagram"}"#])
        == .refused("the renderer failed on this diagram"), "a panic's refusal is read past noise")

    let argv = MermaidCommand.argv(source: "flowchart TD\n  A[\"每 5 分钟\"] --> B", dark: true, scale: 2)
    check(argv.map { Array($0.prefix(2)) + Array($0.dropFirst(3)) }
        == ["mermaid", "--source", "--scale", "2", "--inline", "--dark"], "argv, dark")
    check(argv.flatMap { Data(base64Encoded: $0[2]) }.map { String(decoding: $0, as: UTF8.self) }
        == "flowchart TD\n  A[\"每 5 分钟\"] --> B", "the source travels as base64 and reads back")
    check(MermaidCommand.argv(source: "flowchart TD", dark: false, scale: 3)?.last == "--inline", "argv, light")
    check(MermaidCommand.argv(source: "", dark: false, scale: 2) == nil, "nothing to draw is not asked")
    check(MermaidCommand.argv(source: "flowchart TD", dark: false, scale: 0) == nil
        && MermaidCommand.argv(source: "flowchart TD", dark: false, scale: 5) == nil, "a scale attache-cli refuses is not asked")
    check(MermaidCommand.argv(source: String(repeating: "x", count: MermaidCommand.maxSource + 1), dark: false, scale: 2) == nil,
          "a block past attache-cli's limit is not put on a command line")

    let key = MermaidCommand.key(source: "flowchart TD", dark: false, scale: 2)
    check(key.count == 64 && key == MermaidCommand.key(source: "flowchart TD", dark: false, scale: 2), "the key is stable")
    check(key != MermaidCommand.key(source: "flowchart TD", dark: true, scale: 2), "dark is another picture")
    check(key != MermaidCommand.key(source: "flowchart TD", dark: false, scale: 3), "another scale is another picture")
    check(key != MermaidCommand.key(source: "flowchart LR", dark: false, scale: 2), "another source is another picture")
}

// MARK: - Privacy guard
//
// What reaches a command line is the half that matters: a placeholder is
// put on one only in its exact shape, so no text from a reply can ride in
// as a shell word.

do {
    check(GuardCommands.isToken("⟦ip:7f3a9c⟧") && GuardCommands.isToken("⟦word:0123456789abcdef⟧"), "placeholders pass")
    for bad in ["⟦ip:7f3a⟧", "⟦IP:7f3a9c⟧", "⟦ip:7f3a9c⟧ ", "⟦ip:7f3a9c⟧;rm", "ip:7f3a9c", "⟦ip:zzzzzz⟧", "⟦ip:7f3a9c⟧\n"] {
        check(!GuardCommands.isToken(bad), "not a placeholder: \(bad.debugDescription)")
    }
    check(GuardCommands.reveal(["⟦ip:7f3a9c⟧", "$(id)"]) == nil, "one bad word refuses the whole reveal")
    check(GuardCommands.reveal([]) == nil, "an empty reveal is not asked")
    check(GuardCommands.install("claude") == ["guard", "install", "claude"], "install argv")
    check(GuardCommands.install("bash") == nil, "an agent attache-cli does not know is not asked")
    check(GuardCommands.pause(minutes: -5) == ["guard", "pause", "0"], "a negative pause resumes")

    var rules = GuardRules()
    rules.words = [GuardWord(text: "studio-mac")]
    rules.patterns = [GuardPattern(name: "ticket", pattern: #"ACME-(\d+)"#, kind: "ticket", action: .maskOnly)]
    rules.detect = ["email": false]
    rules.allow = ["git@github.com"]
    let argv = GuardCommands.setRules(rules)!
    let sent = Data(base64Encoded: argv[3]).flatMap { try? JSONSerialization.jsonObject(with: $0) as? [String: Any] }
    check((sent?["word"] as? [[String: Any]])?.first?["ignore_case"] as? Bool == true, "words go as attache-cli spells them")
    check((sent?["pattern"] as? [[String: Any]])?.first?["action"] as? String == "mask_only", "actions too")
    check(sent?["id"] == nil && (sent?["word"] as? [[String: Any]])?.first?["id"] == nil, "the page's row ids stay here")
    let back = GuardCommands.parseRules(["rules": sent!])
    check(back?.words.first?.text == "studio-mac" && back?.patterns.first?.action == .maskOnly
        && back?.detects("email") == false && back?.detects("ipv4_lan") == true && back?.detects("ipv4_loopback") == false,
          "rules read back as they were sent, with defaults for switches not written")
    check(GuardCommands.parseRules(["rules": NSNull(), "why": "broken"]) == nil, "an unreadable file is no rules, not empty rules")

    let test = GuardCommands.parseTest(object(#"{"hits":[{"start":4,"end":13,"kind":"ip","rule":"ipv4_public","verdict":"mask"}],"masked":"ssh ⟦ip:7f3a9c⟧","blocked":false,"errors":[{"pattern":0,"why":"unclosed group"}]}"#))
    check(test?.hits.first?.start == 4 && test?.hits.first?.verdict == "mask" && test?.errors == ["unclosed group"], "test result")
    check(GuardCommands.tokens(in: "a ⟦ip:7f3a9c⟧ b ⟦ip:7f3a9c⟧ ⟦email:0011aa⟧") == ["⟦ip:7f3a9c⟧", "⟦email:0011aa⟧"],
          "placeholders in a text, once each, in order")
    check(!AttacheCliLink.environment.keys.contains { GuardCommands.agentMarks.contains($0) },
          "attache-cli never inherits an agent's marks from this app")
}

// The values shown in place of placeholders: one command for a whole page,
// never a second ask for a token already being asked, and a token the host
// has no value for is not asked again on every redraw.
MainActor.assumeIsolated {
    var asked: [[String]] = []
    var answers: [@MainActor ([String]?) -> Void] = []
    var scheduled: [@MainActor () -> Void] = []
    var clock = Date(timeIntervalSince1970: 1_000)
    let values = GuardValues(run: { args, done in asked.append(args); answers.append(done) },
                             schedule: { scheduled.append($0) }, now: { clock })
    let a = "⟦ip:aaaaaa⟧", b = "⟦ip:bbbbbb⟧", c = "⟦email:cccccc⟧"
    var fired = [String]()
    values.want([a, b, a], then: { fired.append("first \($0)") })
    values.want([b, c, "$(id)"], then: { fired.append("second \($0)") })
    check(asked.isEmpty && scheduled.count == 1, "asks are gathered until the main queue turns, and scheduled once")
    scheduled.removeFirst()()
    check(asked == [["guard", "reveal", a, b, c]], "one reveal for every token wanted that turn; a non-token never reaches it")
    values.want([a], then: { fired.append("third \($0)") })
    check(asked.count == 1 && scheduled.isEmpty, "a token already being asked is not asked twice")
    answers[0]([#"{"values":{"⟦ip:aaaaaa⟧":"192.0.2.1","⟦email:cccccc⟧":"user@example.com"}}"#])
    check(values.value(a) == "192.0.2.1" && values.value(c) == "user@example.com" && values.value(b) == nil, "values learned")
    check(fired == ["first true", "second true", "third true"], "everyone waiting on a value that arrived is told, once")
    fired = []
    check(!values.want([b], then: { fired.append("again \($0)") }), "a token the host had no value for is not asked again at once")
    check(scheduled.isEmpty && fired.isEmpty, "and nobody is told anything")
    clock = clock.addingTimeInterval(GuardValues.retryAfter + 1)
    check(values.want([b], then: { fired.append("later \($0)") }), "but is asked again later")
    scheduled.removeFirst()()
    check(asked.last == ["guard", "reveal", b], "as itself")
    answers[1](nil)
    check(fired == ["later false"], "a host that did not answer ends the wait, saying nothing was learned")
    fired = []
    check(!values.want([a, c], then: { fired.append("known \($0)") }), "known values need no ask")
    check(scheduled.isEmpty && fired.isEmpty, "and no callback")
    values.forget([a])
    check(values.value(a) == nil && values.value(c) != nil, "a forgotten value is gone from memory")
    values.forgetAll()
    check(values.value(c) == nil, "all of them")
    let many = (0..<(GuardValues.batch + 5)).map { String(format: "⟦ip:%06x⟧", $0) }
    values.want(many, then: { _ in })
    scheduled.removeFirst()()
    check(asked.count == 4 && asked[2].count == GuardValues.batch + 2 && asked[3].count == 5 + 2,
          "a long page is asked in pieces")
}

// Window tags: what reaches tmux is built from ids alone, and the ids read
// back out of a window option are exactly the ones put in.
do {
    check(TagCommands.ids(in: "a1,b2,a1,,bad id,c-3") == ["a1", "b2", "c-3"],
          "a window option reads as its ids, in order, without repeats or anything that is not an id")
    check(TagCommands.ids(in: "") == [], "an unset option is no tags")
    check(TagCommands.setWindowTags(window: "@25", ids: ["a1", "b2"])
              == "set-option -w -t @25 @attache_tags a1,b2", "tags go on by window id")
    check(TagCommands.setWindowTags(window: "@25", ids: [])
              == "set-option -wu -t @25 @attache_tags", "no tags unsets the option")
    check(TagCommands.setWindowTags(window: "@25", ids: ["x y", "a1;kill-server"])
              == "set-option -wu -t @25 @attache_tags", "text that is not an id never reaches the command")
    check(TagCommands.setWindowTags(window: "Dev", ids: ["a1"]) == nil, "a window named, not id'd, is refused")
    check(TagCommands.windowRevisionBump(at: Date(timeIntervalSince1970: 1.5))
              == "set-option -g @attache_window_tags_rev 1500", "the window revision is in milliseconds")
    check(TagCommands.save(id: nil, name: "持续跟进", color: "orange")
              == ["tag", "save", "--name", Data("持续跟进".utf8).base64EncodedString(), "--color", "orange"],
          "a name goes base64-encoded")
    check(TagCommands.save(id: nil, name: "A", color: "mauve") == nil, "an unknown colour is refused here")
    check(TagCommands.save(id: "x y", name: "A", color: "red") == nil, "so is a bad id")
    let list = TagCommands.parse([#"{"tags":[{"id":"a1","name":"Daily","color":"blue"},{"id":"b2","name":"X","color":"mauve"},{"id":"bad id","name":"Y"}],"colors":[]}"#])
    check(list?.map(\.id) == ["a1", "b2"] && list?.last?.color == "gray",
          "the list reads its tags, an unknown colour as gray, and drops a bad id")
    check(TagCommands.parse([]) == nil, "no answer is not an empty list")
    check(TagCommands.parse([#"{"tags":[],"colors":[]}"#]) == [], "but an empty answer is")
    if case .failure(let f) = TagCommands.answer(["usage"], flag: "saved") {
        check(f.message.contains("0.3.22"), "an attache-cli that does not know tags says which one does")
    } else {
        check(false, "an attache-cli that does not know tags is a failure")
    }
}

// MARK: - A window's name

// The rule every client follows (cli/README.md, "A window's name"): the
// person's name, else the agent's topic, else its label, else the program.
do {
    let titled = AgentRow(object(#"{"pane":"%5","window":"@2","kind":"claude","title":"✳ Fix the rail","topic":"Fix the rail","label":"Claude"}"#))!
    let untitled = AgentRow(object(#"{"pane":"%6","window":"@3","kind":"claude","title":"✳ Claude Code","topic":null,"label":"Claude"}"#))!
    let older = AgentRow(object(#"{"pane":"%7","window":"@4","kind":"agy","title":"agy"}"#))!
    check(WindowName.heading(renamedTitle: "部署脚本", agent: titled, command: "2.1.333", windowName: "w") == "部署脚本",
          "a name a person gave wins over everything")
    check(WindowName.heading(renamedTitle: nil, agent: titled, command: "2.1.333", windowName: "w") == "Fix the rail",
          "then what the agent calls the conversation")
    check(WindowName.heading(renamedTitle: nil, agent: untitled, command: "2.1.333", windowName: "w") == "Claude",
          "then the agent's name, never the version Claude names its process after")
    check(WindowName.heading(renamedTitle: nil, agent: older, command: "agy", windowName: "w") == "agy",
          "an attache-cli from before label gives the kind")
    check(WindowName.heading(renamedTitle: "", agent: nil, command: "zsh", windowName: "w") == "zsh",
          "a shell window is the program running, not its own title")
    check(WindowName.heading(renamedTitle: nil, agent: nil, command: nil, windowName: "w") == "w",
          "and the tmux name only until tmux has said anything else")
    check(WindowName.renameArguments(pane: "%5", name: "我的 #{pane_id}")
              == ["rename", "%5", "--name", Data("我的 #{pane_id}".utf8).base64EncodedString()],
          "a name goes base64-encoded, so ssh and tmux see no characters of it")
    check(WindowName.renameArguments(pane: "%5", name: "") == ["rename", "%5", "--name", "="],
          "a restore is a word ssh keeps, not an empty one it drops")
    check(WindowName.renameArguments(pane: "@5", name: "x") == nil, "only a pane is renamed")
    check(WindowName.refusal([#"{"renamed":true,"pane":"%5","name":"x"}"#]) == nil, "renamed")
    check(WindowName.refusal([#"{"renamed":false,"pane":"%5","why":"no such pane"}"#]) == "no such pane", "refused, with why")
    check(WindowName.refusal(nil) != nil && WindowName.refusal(["usage"]) != nil, "no answer is a failure")
    check(WindowName.renamedTitle(fromSubscriptionValue: "1\u{01}a \u{01} b") == "a \u{01} b",
          "a renamed title is read whole, separator and all")
    check(WindowName.renamedTitle(fromSubscriptionValue: "\u{01}✳ Fix the rail") == nil, "an agent's title is not a name")
    check(WindowName.renamedTitle(fromSubscriptionValue: "") == nil, "nor is nothing")
}

print(failures == 0 ? "\(cases) cases, all pass" : "\(failures) of \(cases) cases fail")
exit(failures == 0 ? 0 : 1)
