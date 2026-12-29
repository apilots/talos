package love.talos.android

import kotlinx.coroutines.ExperimentalCoroutinesApi
import kotlinx.coroutines.awaitCancellation
import kotlinx.coroutines.flow.flow
import kotlinx.coroutines.test.*
import love.talos.account.AccountComputer
import love.talos.sdk.*
import love.talos.storage.*
import org.junit.Assert.*
import org.junit.Test

internal class MemoryVault : Vault {
    var saved: Credential? = null
    private val drafts = mutableMapOf<Triple<String, String, String?>, Draft>()
    override suspend fun credential() = saved
    override suspend fun save(credential: Credential) { saved = credential }
    override suspend fun read(user: String, computer: String, session: String?) =
        drafts[Triple(user, computer, session)] ?: Draft()
    override suspend fun write(user: String, computer: String, session: String?, draft: Draft) {
        drafts[Triple(user, computer, session)] = draft
    }
    override suspend fun clear() { drafts.clear(); saved = null }
}

internal class TestGateway : Gateway {
    val requests = mutableListOf<Pair<String, String>>()
    var loseResponse = false
    var running = false
    var streams = 0
    var stopped: Pair<String, String>? = null
    private var messages = emptyList<Message>()
    override suspend fun recent(cursor: String?) = SessionPage(emptyList(), null)
    override suspend fun send(sessionId: String, requestId: String, text: String, newSession: Boolean): Admission {
        requests.add(sessionId to requestId)
        if (loseResponse) throw TalosException(TalosException.Reason.NETWORK)
        messages = messages + Message(requestId, requestId, true, text)
        return Admission(requestId, AdmissionStatus.ACCEPTED)
    }
    override suspend fun snapshot(sessionId: String) =
        Snapshot(messages, if (running) messages.last().turnId else null, false, false, false)
    override fun observe(sessionId: String) = flow {
        streams++
        try {
            emit(snapshot(sessionId))
            if (running) awaitCancellation()
        } finally { streams-- }
    }
    override suspend fun stop(sessionId: String, turnId: String): StopOutcome {
        stopped = sessionId to turnId
        running = false
        return StopOutcome.CANCELLED
    }
}

@OptIn(ExperimentalCoroutinesApi::class)
class ConversationTest {
    private val vault = MemoryVault()
    private val gateway = TestGateway()
    private fun TestScope.open() = Conversation(backgroundScope, gateway, vault, "user", "mac", null) { fail() }
        .also { runCurrent() }

    @Test fun admissionAndFollowUpClearTheirOwnDrafts() = runTest {
        val chat = open()
        chat.edit("first")
        chat.send()
        chat.send()
        runCurrent()
        val session = gateway.requests.single().first
        assertEquals(session, chat.chat.value.sessionId)
        chat.edit("follow up")
        chat.send()
        runCurrent()
        assertEquals(2, gateway.requests.size)
        assertEquals(session, gateway.requests.last().first)
        assertTrue(vault.read("user", "mac", session).text.isEmpty())
        assertTrue(vault.read("user", "mac", null).text.isEmpty())
        assertEquals(listOf("first", "follow up"), chat.chat.value.snapshot?.messages?.map { it.text })
    }

    @Test fun uncertainWriteRestoresItsIdentityWithoutAutomaticReplay() = runTest {
        gateway.loseResponse = true
        val chat = open()
        chat.edit("one")
        chat.send()
        runCurrent()
        chat.close()
        val restored = open()
        assertEquals(Problem.UNCONFIRMED, restored.chat.value.problem)
        assertEquals(1, gateway.requests.size)
        gateway.loseResponse = false
        restored.retry()
        runCurrent()
        assertEquals(2, gateway.requests.size)
        assertEquals(gateway.requests.first(), gateway.requests.last())
        assertNull(restored.chat.value.problem)
    }

    @Test fun backgroundCancelsStreamAndStopUsesOriginalTurn() = runTest {
        gateway.running = true
        val chat = open()
        chat.edit("go")
        chat.send()
        runCurrent()
        assertEquals(1, gateway.streams)
        chat.visible(false)
        runCurrent()
        assertEquals(0, gateway.streams)
        chat.visible(true)
        runCurrent()
        assertEquals(1, gateway.streams)
        chat.stop()
        runCurrent()
        assertEquals(gateway.requests.single(), gateway.stopped)
        assertNull(chat.chat.value.snapshot?.activeTurnId)
    }

    @Test fun draftFollowsAccountAndComputer() = runTest {
        val workspace = Workspace(backgroundScope, gateway, vault, "user", AccountComputer("mac", "Mac", true)) { fail() }
        workspace.open()
        runCurrent()
        workspace.chat.value!!.edit("private")
        workspace.back()
        runCurrent()
        assertTrue(vault.read("user", "pc", null).text.isEmpty())
        assertTrue(vault.read("other", "mac", null).text.isEmpty())
        workspace.open()
        runCurrent()
        assertEquals("private", workspace.chat.value!!.chat.value.draft)
        workspace.close()
    }
}
