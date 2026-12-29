package love.talos.sdk

import kotlin.test.*

class TurnActivityTest {
    private val identity = """{"sessionId":"s","turnId":"t"}"""

    private fun message(id: String, blocks: String, role: String = "agent") =
        """{"turnId":"t","messageId":"$id","role":"$role","blocks":[$blocks]}"""

    private val calls = message("m", """
        {"blockId":"r","startedAt":4,"status":"running","content":{"type":"reasoning","data":{"text":"Check"}}},
        {"blockId":"a","content":{"type":"toolCall","data":{"name":"Bash","callId":"a",
          "arguments":{"state":"complete","value":{"command":"pwd","other":"private"}}}}},
        {"blockId":"b","content":{"type":"toolCall","data":{"name":"Read","callId":"b",
          "arguments":{"state":"complete","value":{"path":".env"}}}}}
    """)

    @Test
    fun subagentAcknowledgementUsesTheActualRecipient() {
        for (recipient in listOf("parent", "child")) {
            val response = message("ack", """
                {"blockId":"b","content":{"type":"toolResult","data":{"callId":"a","toolName":"send_message",
                  "isError":false,"content":[{"type":"subagent_result","result":{"operation":"sendMessage","result":{
                    "accepted":true,"providerKind":"kernel","turn":{"sessionId":"$recipient","turnId":"actual"},
                    "subagent":{"path":"/root/review","sessionId":"child","parent":{"sessionId":"parent"}}}}}]}}}
            """, "tool")
            val rows = projectTurn("t", listOf(decode<WireMessage>(response)), Outcome.COMPLETED, null)
            val output = assertNotNull((rows.single().activity!!.items.single() as ToolStep).output)
            assertContains(output, if (recipient == "parent") "from: /root/review" else "agent: /root/review")
            assertContains(output, "session: $recipient")
            assertContains(output, "turn: actual")
        }
    }

    @Test
    fun historyJoinsParallelToolsWithTheirCallsAndKeepsOnlyTheLastAnswerFooter() {
        val results = message("results", """
            {"blockId":"b","content":{"type":"toolResult","data":{"toolName":"Read","callId":"b",
              "isError":true,"content":[{"type":"text","text":"private"}]}}},
            {"blockId":"a","completedAt":10,"content":{"type":"toolResult","data":{"toolName":"Bash","callId":"a",
              "isError":false,"metrics":{"executionDurationMs":3.6},
              "content":[{"type":"bash_output","stdout":"ok","stderr":"private","exit_code":0}]}}}
        """, "tool")
        val answer = message("answer", """
            {"blockId":"one","content":{"type":"assistantText","data":{"phase":"finalAnswer","text":"First"}}},
            {"blockId":"two","completedAt":15,"content":{"type":"assistantText","data":{"phase":"finalAnswer","text":"Last"}}}
        """)
        val history = decode<History>("""{"data":[{"identity":$identity,"completedEventSeq":15,
            "result":{"status":"completed","result":{"messages":[$calls,$results,$answer],
            "metrics":{"durationMs":2500,"usage":{"total_tokens":24,"output_tokens":10}}}}}]}""")
        val rows = Projection.combine("s", history, Current(lastCompletedEventSeq = 15))!!.snapshot().messages
        assertEquals(listOf("First", "Last"), rows.map { it.text })
        val activity = assertNotNull(rows.first().activity)
        assertEquals(2500L, activity.durationMs)
        assertEquals(4000L, activity.startedAtMs)
        assertEquals(Outcome.COMPLETED, activity.outcome)
        val live = projectTurn("t", decode<List<WireMessage>>("[$calls]"), Outcome.RUNNING, null).single()
        assertEquals(live.id, activity.anchor)
        val (bash, read) = activity.items.filterIsInstance<ToolStep>()
        assertEquals("pwd", bash.input)
        assertEquals("ok", bash.output)
        assertEquals(4L, bash.durationMs)
        assertEquals(0L, bash.exitCode)
        assertEquals(ToolStep.State.FAILED, read.state)
        assertNull(read.input)
        assertNull(read.output)
        assertFalse(rows.toString().contains("private"))
        assertNull(rows.first().reply)
        assertEquals(4.0, rows.last().reply?.tokensPerSecond)
        assertEquals(15000L, rows.last().reply?.completedAtMs)
    }

    @Test
    fun streamingUpdatesAreImmutableAndRedactCredentialsAcrossChunks() {
        val current = decode<Current>("""{"lastCompletedEventSeq":0,"activeTurn":{
            "identity":$identity,"state":"running","messages":[$calls],"lastEventId":"1","lastEventSeq":1}}""")
        val state = Projection.combine("s", History(data = emptyList()), current)!!
        fun delta(block: String, delta: String) {
            val seq = state.sequence + 1
            val event = """{"type":"agent","data":{"identity":$identity,"payload":{"type":"messageBlockDelta",
                "data":{"messageId":"m","blockId":"$block","delta":$delta}}}}"""
            assertEquals(Projection.Change.PUBLISH, state.apply(Record("$seq", seq, decode(event))))
        }
        fun stdout(text: String) = delta("a", """{"type":"toolProgress","data":{"kind":"stdout","text":"$text"}}""")
        fun items() = state.snapshot().messages.single().activity!!.items
        val original = items()
        delta("r", """{"type":"text","data":" now"}""")
        assertEquals(ActivityItem.Reasoning("Check", true), original.first())
        assertEquals(ActivityItem.Reasoning("Check now", true), items().first())
        stdout("ok")
        assertEquals("ok", (items()[1] as ToolStep).output)
        stdout(" pass")
        stdout("word=private")
        stdout("suffix")
        assertNull((items()[1] as ToolStep).output)
        val waiting = """{"type":"agent","data":{"identity":$identity,"payload":{"type":"waitingForInput"}}}"""
        assertEquals(Projection.Change.RELOAD, state.apply(Record("7", 7, decode(waiting))))
    }

    @Test
    fun steeringAndInterruptedPendingTextStayVisibleOutsideProcess() {
        val steer = message("steer", """
            {"blockId":"u","content":{"type":"userContent","data":{"type":"text","text":"Change"}}}
        """, "user")
        val reply = message("last", """
            {"blockId":"c","completedAt":10,"content":{"type":"assistantText","data":{"phase":"commentary","text":"Checking"}}},
            {"blockId":"p","status":"cancelled","content":{"type":"assistantText","data":{"phase":"pending","text":"Partial"}}}
        """)
        val rows = projectTurn("t", decode<List<WireMessage>>("[$calls,$steer,$reply]"), Outcome.INTERRUPTED, null)
        assertEquals(listOf("", "Change", "Partial"), rows.map { it.text })
        assertNull(rows.first().activity?.durationMs)
        assertEquals(ActivityItem.Commentary("Checking"), rows.last().activity!!.items.single())
        assertEquals(6000L, rows.last().activity?.durationMs)
        assertEquals(Outcome.INTERRUPTED, rows.last().activity?.outcome)
        assertNull(rows.last().reply)
    }
}
