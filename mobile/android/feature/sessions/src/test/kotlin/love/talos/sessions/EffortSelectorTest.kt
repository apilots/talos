package love.talos.sessions

import love.talos.sdk.ProviderModel
import love.talos.sdk.ProviderOptions
import androidx.compose.ui.unit.dp
import org.junit.Assert.*
import org.junit.Test

class EffortSelectorTest {
    private val model = ProviderModel("demo", "model", "Demo", listOf("low", "medium", "high", "xhigh", "max"),
        defaultEffort = "medium", reset = "required")

    @Test fun refreshingDraftRebindsOnlyMatchingModelsAndSupportedEfforts() {
        val draft = ProviderOptions("codex", model, "high")
        val other = model.copy(provider = "other")
        val fresh = model.copy(name = "Updated")
        assertEquals(ProviderOptions("codex", fresh, "high"), draft.withFreshModels(listOf(other, fresh)))
        val reduced = fresh.copy(efforts = listOf("low"), defaultEffort = "low")
        assertEquals(ProviderOptions("codex", reduced), draft.withFreshModels(listOf(reduced)))
        assertEquals(ProviderOptions("codex"), draft.withFreshModels(listOf(other)))
    }

    @Test fun confirmedValueWinsOverModelDefault() {
        val choices = model.effortOptions(allowReset = true)
        assertEquals(model.efforts, choices)
        assertEquals(listOf("xhigh"), choices.filter { model.isSelectedEffort(it, "xhigh") })
        assertFalse(choices.any { model.isSelectedEffort(it, null) })
        for (reset in listOf("off", "inherit")) {
            val optional = model.copy(reset = reset)
            assertEquals(listOf<String?>(null), optional.effortOptions(true).filter { optional.isSelectedEffort(it, null) })
            assertEquals(model.efforts, optional.effortOptions(false))
        }
    }

    @Test fun sixLabelsFitOneTwoOrThreeBalancedRowsBeforeFallingBackToWrapping() {
        val english = listOf(48, 48, 78, 54, 91, 95).map { it.dp }
        assertEquals(6, effortColumns(english, 480.dp))
        assertEquals(3, effortColumns(english, 342.dp))
        assertEquals(2, effortColumns(english, 230.dp))
        assertEquals(1, effortColumns(english, 140.dp))
        assertEquals(6, effortColumns(List(6) { 48.dp }, 342.dp))
        assertEquals(1, effortColumns(listOf(500.dp), 200.dp))
    }

    @Test fun aNonNullToggleSelectionMeansOn() {
        val toggle = model.copy(efforts = listOf("high"), toggle = true, reset = "off")
        assertEquals(listOf("high"), toggle.effortOptions(true).filter { toggle.isSelectedEffort(it, "medium") })
    }
}
