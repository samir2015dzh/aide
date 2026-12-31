package io.aide.android

import io.aide.android.api.AgentDraft
import io.aide.android.api.AttachmentInfo
import io.aide.android.api.AgentMessage
import io.aide.android.api.Question
import io.aide.android.api.QuestionAsked
import io.aide.android.api.QuestionResolved
import io.aide.android.api.RolledBack
import io.aide.android.api.SessionEvent
import io.aide.android.api.StatusChanged
import io.aide.android.api.ToolCall
import io.aide.android.api.ToolResult
import io.aide.android.api.TurnCompleted
import io.aide.android.api.Failure
import io.aide.android.api.MessageReceived
import io.aide.android.api.UserMessage
import io.aide.android.api.WorkspaceRequest
import io.aide.android.model.Item
import io.aide.android.model.Transcript
import io.aide.android.model.stepSummary
import io.aide.android.model.unnamed
import org.junit.Assert.assertEquals
import org.junit.Assert.assertTrue
import org.junit.Test

class TranscriptTest {
    @Test fun aWorkspaceRequestEachChangeAsItStands() {
        val t = Transcript()
        t.add(SessionEvent(seq = 1, workspaceRequest = WorkspaceRequest("wr_1", "tool", "pending", "agent", item = "ripgrep")))
        t.add(SessionEvent(seq = 2, workspaceRequest = WorkspaceRequest("wr_1", "tool", "approved", "c_coord", "muse", "ripgrep", "ok")))
        val items = t.items()
        assertEquals(listOf("pending", "approved"), items.map { (it as Item.Workspace).request.status })
        assertEquals("muse", (items[1] as Item.Workspace).request.fromName)
    }

    // 所有者 2026-12-16: a run of calls an agent named only by their kind ("other", as DSH's are) reads as the desktop's
    // line, "使用了 10 个工具", never "10 次工具调用 · other"; a run of kinds counts each, in the order they came.
    @Test fun aRunOfCallsSaysWhatTheyDidAsTheDesktop() {
        val t = Transcript()
        (1..10).forEach { t.add(SessionEvent(seq = it.toLong(), toolCall = ToolCall(callId = "a$it", kind = "other"))) }
        val run = (t.items().single() as Item.Tools).calls
        assertTrue(run.all { it.unnamed })
        assertEquals("使用了 10 个工具", stepSummary(run, zh = true))
        assertEquals("Used 10 tools", stepSummary(run, zh = false))
        val mixed = Transcript().apply {
            add(SessionEvent(seq = 1, toolCall = ToolCall(callId = "r1", kind = "read", name = "Read")))
            add(SessionEvent(seq = 2, toolCall = ToolCall(callId = "s1", kind = "shell", name = "Bash")))
            add(SessionEvent(seq = 3, toolCall = ToolCall(callId = "r2", kind = "read", name = "Read")))
            add(SessionEvent(seq = 4, toolCall = ToolCall(callId = "d1", kind = "edit", name = "Edit", decision = "deny")))
        }.items().single() as Item.Tools
        assertEquals("读取了 2 个文件、运行了 1 条命令、拒绝了 1 个操作", stepSummary(mixed.calls, zh = true))
        assertEquals("Read 2 files · Ran 1 command · Denied 1 action", stepSummary(mixed.calls, zh = false))
        assertTrue(mixed.calls.none { it.unnamed })
    }

    // 工单 #240: a message an agent sent the session lists the files that came with it.
    @Test fun aMessageToTheSessionListsItsFiles() {
        val t = Transcript()
        val log = AttachmentInfo(name = "build.log", mediaType = "text/plain", size = 23)
        t.add(SessionEvent(seq = 1, messageReceived = MessageReceived("msg_1", "c_muse", "Muse", "look at this", listOf(log))))
        assertEquals(listOf(Item.Message("e1", "Muse", "look at this", sent = false, files = listOf(log))), t.items())
    }

    @Test fun aRollbackStaysInTheConversation() {
        val t = Transcript()
        t.add(SessionEvent(seq = 1, userMessage = UserMessage("two")))
        t.add(SessionEvent(seq = 2, rolledBack = RolledBack(turn = 1, lastTurn = 3, by = "owner")))
        assertEquals(listOf(Item.User("e1", "two"), Item.Rollback("e2", 1, 3)), t.items())
    }

    @Test fun aTurnAsThePageShowsIt() {
        val t = Transcript()
        t.add(SessionEvent(seq = 1, userMessage = UserMessage("fix the test")))
        t.add(SessionEvent(agentDraft = AgentDraft("Look", whole = true)))
        t.add(SessionEvent(agentDraft = AgentDraft("ing…")))
        assertEquals(Item.Draft("draft", "Looking…"), t.items().last())
        t.add(SessionEvent(seq = 2, toolCall = ToolCall("c1", name = "shell", summary = "go test")))
        assertTrue("a stored event ends the draft", t.items().none { it is Item.Draft })
        t.add(SessionEvent(seq = 3, toolCall = ToolCall("c2", name = "edit", summary = "a.go")))
        t.add(SessionEvent(seq = 4, toolResult = ToolResult("c1", summary = "FAIL", isError = true)))
        t.add(SessionEvent(seq = 5, agentMessage = AgentMessage("Fixed.")))
        t.add(SessionEvent(seq = 5, agentMessage = AgentMessage("Fixed.")))  // the stream again after a reconnect
        val items = t.items()
        assertEquals(3, items.size)
        val tools = items[1] as Item.Tools
        assertEquals(listOf("shell", "edit"), tools.calls.map { it.name })
        assertEquals("FAIL", tools.calls[0].result)
        assertTrue(tools.calls[0].isError)
        assertEquals(Item.Agent("e5", "Fixed."), items[2])
        assertEquals(5L, t.lastSeq)
    }

    @Test fun questionsAndFailures() {
        val t = Transcript()
        t.add(SessionEvent(seq = 1, questionAsked = QuestionAsked(Question("q1"))))
        assertEquals(null, (t.items().single() as Item.Asked).resolution)
        t.add(SessionEvent(seq = 2, questionResolved = QuestionResolved("q1", "QUESTION_RESOLUTION_ANSWERED")))
        assertEquals("QUESTION_RESOLUTION_ANSWERED", (t.items().single() as Item.Asked).resolution)
        t.add(SessionEvent(seq = 3, turnCompleted = TurnCompleted(result = "done")))
        assertEquals(1, t.items().size)
        t.add(SessionEvent(seq = 4, turnCompleted = TurnCompleted(isError = true, failure = Failure(message = "rate limited"))))
        assertEquals(Item.TurnEnd("e4", true, "rate limited"), t.items().last())
    }

    // 工单 #143: a message's bubble has its words as written, without the list of its files the machine adds for the
    // agent, and the files themselves.
    @Test fun messageFiles() {
        val t = Transcript()
        val list = "[Aide] Attached files, saved on this machine outside the worktree:\n- /m/a/shot.png (image/png, 3 bytes)"
        val shot = AttachmentInfo(name = "shot.png", mediaType = "image/png", size = 3, sha256 = "ab", image = true)
        t.add(SessionEvent(seq = 1, userMessage = UserMessage(text = "看这张\n\n$list", attachments = listOf(shot))))
        t.add(SessionEvent(seq = 2, userMessage = UserMessage(text = list, attachments = listOf(shot))))
        assertEquals(listOf(Item.User("e1", "看这张", files = listOf(shot)), Item.User("e2", "", files = listOf(shot))), t.items())
    }

    // 工单 #323: a call its failed turn left without a result is unknown; one that answered is not.
    @Test fun aTurnCutShortInATool() {
        val t = Transcript()
        t.add(SessionEvent(seq = 1, toolCall = ToolCall(callId = "c1", name = "bash")))
        t.add(SessionEvent(seq = 2, toolResult = ToolResult(callId = "c1", summary = "ok")))
        t.add(SessionEvent(seq = 3, toolCall = ToolCall(callId = "c2", name = "bash")))
        val unknown = { t.items().filterIsInstance<Item.Tools>().flatMap { it.calls }.map { it.unknown } }
        assertEquals(listOf(false, false), unknown())
        t.add(SessionEvent(seq = 4, turnCompleted = TurnCompleted(isError = true, failure = Failure(message = "DSH stopped"))))
        assertEquals(listOf(false, true), unknown())
    }

    @Test fun whereDshRunsTheSession() {
        val t = Transcript()
        t.add(SessionEvent(seq = 1, status = StatusChanged(reason = "dsh_by_itself")))
        t.add(SessionEvent(seq = 2, status = StatusChanged(reason = "dsh_desktop")))
        assertEquals(listOf(false, true), t.items().map { (it as Item.DshRuns).inDesktop })
    }
}
