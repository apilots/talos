package love.talos.sessions

import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.ui.draw.clip
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.rememberTextMeasurer
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.foundation.clickable
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.*
import androidx.compose.material3.*
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import love.talos.ui.stringResource
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.async
import kotlinx.coroutines.coroutineScope
import kotlinx.coroutines.currentCoroutineContext
import kotlinx.coroutines.ensureActive
import kotlinx.coroutines.launch
import love.talos.sdk.*
import love.talos.ui.ProviderIcon
import love.talos.ui.TalosColors

internal fun permissionLabel(mode: String) = when (mode) {
    "askForApproval" -> R.string.provider_ask
    "approveForMe" -> R.string.provider_auto
    else -> R.string.provider_full
}

@Composable
private fun effortLabel(value: String) = when (value) {
    "low", "light" -> stringResource(R.string.provider_low)
    "medium" -> stringResource(R.string.provider_medium)
    "high" -> stringResource(R.string.provider_high)
    "xhigh" -> stringResource(R.string.provider_xhigh)
    "max" -> stringResource(R.string.provider_max)
    else -> value
}

internal fun ProviderOptions.withFreshModels(models: List<ProviderModel>): ProviderOptions {
    val old = model ?: return this
    val selected = models.firstOrNull { it.provider == old.provider && it.id == old.id }
    return copy(
        model = selected,
        effort = effort?.takeIf { selected != null && it in selected.efforts } ?: selected?.defaultEffort,
    )
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ProviderSheet(
    gateway: Gateway, computer: String, sessionId: String?, provider: String, options: ProviderOptions?,
    locked: Boolean, onOptions: (ProviderOptions) -> Unit, onDismiss: () -> Unit, agentId: String? = null,
    projectId: String? = null, side: Boolean = false, sideInfo: SideChat? = null, inherited: ProviderSettings? = null,
) {
    val creating = sessionId == null
    var draft by remember(gateway, sessionId, agentId, projectId) { mutableStateOf(options ?: ProviderOptions(provider)) }
    val kind = if (creating) draft.provider else provider
    val scope = rememberCoroutineScope()
    var revision by remember(gateway, sessionId, kind, agentId) { mutableIntStateOf(0) }
    var providers by remember(gateway) { mutableStateOf(emptyList<String>()) }
    var showProviders by remember { mutableStateOf(false) }
    var current by remember(gateway, sessionId, kind, agentId) { mutableStateOf<ProviderSettings?>(null) }
    var catalog by remember(gateway, sessionId, kind, agentId) { mutableStateOf<ProviderCatalog?>(null) }
    var loading by remember(gateway, sessionId, kind, agentId, revision) { mutableStateOf(true) }
    var failure by remember(gateway, sessionId, kind, agentId, revision) { mutableStateOf<Int?>(null) }
    var saving by remember { mutableStateOf(false) }
    var confirmation by remember(kind, current, locked) { mutableStateOf<ProviderChange.Permission?>(null) }
    val writable = !locked && !saving && !loading && failure == null
    LaunchedEffect(gateway, sessionId, kind, agentId, revision) {
        val refresh = revision > 0
        try {
            if (sessionId == null) {
                // Only overlap a previously verified choice. Revalidate before
                // publishing either selection, even when its catalog returns first.
                val prewarm = if (projectId == null && !side) "draft" else null
                val fresh = coroutineScope {
                    val early = if (kind in providers) async { gateway.providerCatalog(kind, refresh = refresh, prewarm = prewarm) } else null
                    val available = gateway.providers()
                    ensureActive()
                    providers = available
                    if (kind !in available) {
                        early?.cancel()
                        null
                    } else early?.await() ?: gateway.providerCatalog(kind, refresh = refresh, prewarm = prewarm)
                } ?: run {
                    failure = R.string.provider_unavailable
                    return@LaunchedEffect
                }
                currentCoroutineContext().ensureActive()
                if (draft.provider != kind) return@LaunchedEffect
                catalog = fresh
                draft = draft.withFreshModels(fresh.models).copy(
                    permission = draft.permission?.takeIf { it in fresh.permissions },
                    defaultInput = fresh.defaultInput,
                )
                if (!side) onOptions(draft)
            } else {
                val fresh = gateway.providerSettings(sessionId, kind, agentId, refresh)
                currentCoroutineContext().ensureActive()
                current = fresh
                catalog = fresh.catalog
            }
        } catch (e: TalosException) {
            failure = if (e.code == "providerAuthenticationRequired") R.string.provider_auth else R.string.provider_failed
        } finally {
            loading = false
        }
    }
    // Inherited values are display defaults, never implicit overrides on a later send.
    val inheritedAccess = sideInfo?.permission ?: inherited?.effectivePermission
    fun change(update: ProviderChange, confirmed: Boolean = false) {
        if (!writable || saving || catalog == null) return
        val previous = current
        val access = if (creating) draft.permission ?: inheritedAccess ?: catalog?.defaultPermission else previous?.effectivePermission
        if (update is ProviderChange.Permission && !confirmed && update.requiresConfirmation(access)) {
            confirmation = update
            return
        }
        if (creating) {
            draft = when (update) {
                is ProviderChange.Model -> draft.copy(model = update.choice, effort = update.effort)
                is ProviderChange.Permission -> draft.copy(permission = update.mode)
            }
            onOptions(draft)
        } else if (previous != null) {
            saving = true
            scope.launch {
                try {
                    val result = gateway.updateProviderSettings(previous, update, confirmed)
                    current = result
                    catalog = result.catalog
                    onOptions(ProviderOptions(result.provider, result.selected, result.effort, result.effectivePermission))
                } catch (_: TalosException) {
                    failure = R.string.provider_save_failed
                } finally {
                    saving = false
                }
            }
        }
    }

    ModalBottomSheet(onDismissRequest = { if (!saving) onDismiss() }, containerColor = TalosColors.panel,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true, confirmValueChange = {
            it != SheetValue.Hidden || !saving
        })) {
        Row(Modifier.padding(horizontal = 20.dp), verticalAlignment = Alignment.CenterVertically) {
            Text(stringResource(if (agentId == null) R.string.provider_title else R.string.provider_model_title),
                Modifier.weight(1f), fontSize = 20.sp, fontWeight = FontWeight.SemiBold)
            if (saving || loading) CircularProgressIndicator(Modifier.size(22.dp))
            if (!showProviders && kind != "kernel") {
                IconButton({ revision++ }, enabled = !saving && !loading) {
                    Icon(Icons.Default.Refresh, stringResource(R.string.provider_refresh_models))
                }
            }
            IconButton({ if (showProviders) showProviders = false else onDismiss() }, enabled = !saving) {
                Icon(Icons.Default.Close, stringResource(R.string.queue_panel_close))
            }
        }
        Column(Modifier.fillMaxWidth().verticalScroll(rememberScrollState()).padding(20.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp)) {
            if (locked) Text(stringResource(R.string.provider_running), color = TalosColors.muted)
            if (showProviders) {
                providers.forEach { choice ->
                    ProviderChoice(providerName(choice), choice == kind, true, icon = { ProviderIcon(choice, 24.dp) }) {
                        showProviders = false
                        if (kind != choice) {
                            // Invalidate the old model, effort and access before starting the new catalog request.
                            draft = ProviderOptions(choice)
                            onOptions(draft)
                        }
                    }
                }
                Text(stringResource(R.string.provider_locked), color = TalosColors.muted)
            } else {
                val allowChange = !side && creating && !locked && providers.isNotEmpty()
                ModelField("Agent Provider", providerName(kind), allowChange,
                    if (allowChange) Icons.Default.ExpandMore else Icons.Default.Lock, kind) { showProviders = true }
                val problem = failure
                val available = catalog
                if (problem != null) {
                    Text(stringResource(problem), color = TalosColors.gold)
                    TextButton({ revision++ }) { Text(stringResource(R.string.chat_retry)) }
                }
                if (available != null) {
                    key(gateway, sessionId, kind, agentId, side, sideInfo?.id) {
                        val selected = if (!creating) current?.selected else draft.model ?: inherited?.selected
                            ?: available.models.find { it.provider == sideInfo?.provider && it.id == sideInfo.model }
                        val effort = when {
                            !creating -> current?.effort
                            draft.model != null -> draft.effort
                            else -> sideInfo?.effort ?: inherited?.effort
                        }
                        ProviderModels(available, selected, effort, creating && !side, writable, { choice ->
                            if (choice == null && creating) {
                                draft = draft.copy(model = null, effort = null)
                                onOptions(draft)
                            } else if (choice != null) change(ProviderChange.Model(choice, choice.defaultEffort))
                        }, allowReset = !creating) { value -> if (selected != null) change(ProviderChange.Model(selected, value)) }
                        if (agentId == null) {
                            val override = if (creating) draft.permission else current?.permission
                            val effective = override ?: inheritedAccess ?: available.defaultPermission
                            if (effective == "fullAccess") Text(stringResource(R.string.provider_warning), color = TalosColors.gold)
                            if (available.permissions.isNotEmpty() || effective != null) {
                                Text(stringResource(R.string.provider_access), color = TalosColors.muted)
                                (available.permissions + listOfNotNull(effective)).distinct().forEach { mode ->
                                    ProviderChoice(stringResource(permissionLabel(mode)), mode == effective,
                                        writable && mode in available.permissions && mode != effective) {
                                        change(ProviderChange.Permission(mode))
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    confirmation?.let { pending ->
        PermissionConfirmationDialog(
            pending.mode.orEmpty(),
            current?.title?.ifBlank { sessionId.orEmpty() } ?: sideInfo?.title?.ifBlank { sideInfo.id },
            kind, computer, { confirmation = null },
        ) {
            confirmation = null
            change(pending, confirmed = true)
        }
    }
}

@Composable
fun PermissionConfirmationDialog(
    mode: String, session: String?, provider: String, computer: String,
    onDismiss: () -> Unit, sending: Boolean = false, onConfirm: () -> Unit,
) {
    val target = session?.ifBlank { null } ?: stringResource(R.string.provider_new, providerName(provider))
    val message = when (mode) {
        "approveForMe" -> R.string.provider_auto_desc
        else -> R.string.provider_full_desc
    }
    AlertDialog(onDismissRequest = onDismiss,
        title = { Text(stringResource(R.string.provider_confirm)) },
        text = { Text(stringResource(message, target, computer)) },
        dismissButton = { TextButton(onDismiss) { Text(stringResource(R.string.pref_cancel)) } },
        confirmButton = {
            TextButton(onConfirm) {
                Text(stringResource(if (sending) R.string.chat_send else R.string.provider_change), color = MaterialTheme.colorScheme.error)
            }
        })
}

@Composable
internal fun ProviderModels(
    catalog: ProviderCatalog, selected: ProviderModel?, effort: String?, creating: Boolean, enabled: Boolean,
    select: (ProviderModel?) -> Unit, allowReset: Boolean = !creating, setEffort: (String?) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    var search by remember { mutableStateOf("") }
    val available = enabled && (creating || catalog.models.isNotEmpty())
    ModelField(stringResource(R.string.provider_model),
        selected?.name?.takeIf(String::isNotBlank) ?: stringResource(R.string.provider_default), available,
        when {
            !available -> Icons.Default.Lock
            expanded -> Icons.Default.ExpandLess
            else -> Icons.Default.ExpandMore
        }) { expanded = !expanded }
    if (expanded && (creating || catalog.models.isNotEmpty())) {
        OutlinedTextField(search, { search = it }, Modifier.fillMaxWidth(), singleLine = true,
            placeholder = { Text(stringResource(R.string.provider_search)) })
        if (creating) ProviderChoice(stringResource(R.string.provider_default), selected == null, enabled) {
            expanded = false
            select(null)
        }
        val choices = catalog.models.filter {
            listOf(it.name, it.provider, it.id).any { field -> field.contains(search.trim(), ignoreCase = true) }
        }
        if (choices.isEmpty()) Text(stringResource(R.string.provider_empty), color = TalosColors.muted)
        choices.forEach { model ->
            ProviderChoice(model.name, model == selected, enabled && model != selected &&
                (model.reset != "required" || model.defaultEffort != null), detail = model.provider) {
                expanded = false
                select(model)
            }
        }
    }
    if (selected != null && selected in catalog.models && selected.efforts.isNotEmpty()) {
        Text(stringResource(R.string.provider_effort), color = TalosColors.ink, fontWeight = FontWeight.SemiBold,
            modifier = Modifier.padding(top = 12.dp))
        EffortSelector(selected, effort, allowReset, enabled, setEffort)
    }
}

@Composable
private fun ModelField(
    title: String, value: String, enabled: Boolean, symbol: ImageVector, provider: String? = null, onClick: () -> Unit,
) {
    val shape = RoundedCornerShape(16.dp)
    BoxWithConstraints(Modifier.fillMaxWidth().clip(shape).background(TalosColors.base).border(1.dp, TalosColors.line, shape)
        .clickable(enabled = enabled, onClick = onClick).heightIn(min = 54.dp).padding(horizontal = 14.dp, vertical = 10.dp),
        contentAlignment = Alignment.CenterStart) {
        val titleStyle = LocalTextStyle.current.copy(fontSize = 15.sp)
        val valueStyle = titleStyle.copy(fontSize = 14.sp, fontWeight = FontWeight.Normal)
        val measure = rememberTextMeasurer()
        val icons = if (provider != null) 68.dp else 36.dp
        val stacked = with(LocalDensity.current) {
            val width = measure.measure(title, titleStyle).size.width + measure.measure(value, valueStyle).size.width
            width.toDp() + icons > maxWidth
        }
        Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
            if (stacked) Text(title, color = TalosColors.dim, style = titleStyle)
            Row(Modifier.fillMaxWidth(), verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                if (!stacked) Text(title, Modifier.weight(1f), color = TalosColors.dim, style = titleStyle)
                if (provider != null) ProviderIcon(provider, 23.dp)
                Text(value, if (stacked) Modifier.weight(1f, fill = false) else Modifier,
                    style = valueStyle, color = TalosColors.ink)
                Icon(symbol, if (!enabled && provider != null) stringResource(R.string.provider_locked) else null,
                    Modifier.size(18.dp), tint = TalosColors.dim)
            }
        }
    }
}

internal fun ProviderModel.effortOptions(allowReset: Boolean): List<String?> = buildList {
    if (allowReset && reset != "required") add(null)
    addAll(efforts)
}

internal fun ProviderModel.isSelectedEffort(option: String?, current: String?) =
    if (toggle) (option != null) == (current != null) else option == current

private val effortGap = 4.dp

// Measure all labels at the selected weight so changing the selection never moves a row.
internal fun effortColumns(widths: List<Dp>, available: Dp): Int {
    for (rows in 1..widths.size) {
        val columns = (widths.size + rows - 1) / rows
        if (widths.chunked(columns).all { row ->
            row.fold(0.dp) { total, width -> total + width } + effortGap * (row.size - 1) <= available
        }) return columns
    }
    return 1
}

@Composable
internal fun EffortSelector(
    model: ProviderModel, effort: String?, allowReset: Boolean, enabled: Boolean, setEffort: (String?) -> Unit,
) {
    val options = model.effortOptions(allowReset)
    val labels = options.map { value ->
        when {
            value == null -> stringResource(if (model.reset == "inherit") R.string.provider_default else R.string.provider_off)
            model.toggle -> stringResource(R.string.provider_on)
            else -> effortLabel(value)
        }
    }
    val shape = RoundedCornerShape(14.dp)
    BoxWithConstraints(Modifier.fillMaxWidth().background(TalosColors.light, shape)
        .padding(horizontal = 4.dp).selectableGroup()) {
        val measure = rememberTextMeasurer()
        val style = LocalTextStyle.current.copy(fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
        val widths = with(LocalDensity.current) {
            labels.map { (measure.measure(it, style).size.width.toDp() + 18.dp).coerceAtLeast(48.dp) }
        }
        val columns = effortColumns(widths, maxWidth)
        @Composable fun Option(index: Int, modifier: Modifier) {
            val value = options[index]
            val checked = model.isSelectedEffort(value, effort)
            Text(
                labels[index],
                modifier = modifier.clip(RoundedCornerShape(10.dp))
                    .selectable(checked, enabled && !checked, Role.RadioButton) { setEffort(value) }
                    .padding(vertical = 5.dp)
                    .background(if (checked) TalosColors.raised else TalosColors.light, RoundedCornerShape(10.dp))
                    .heightIn(min = 38.dp).wrapContentHeight().padding(horizontal = 9.dp, vertical = 6.dp),
                color = if (checked) TalosColors.blue else TalosColors.dim,
                fontSize = 15.sp, textAlign = TextAlign.Center,
                fontWeight = if (checked) FontWeight.SemiBold else FontWeight.Normal,
            )
        }
        // Keep columns aligned when longer labels need multiple rows.
        val free = maxWidth - effortGap * (columns - 1) - widths.fold(0.dp) { sum, width -> sum + width }
        Column(verticalArrangement = Arrangement.spacedBy(effortGap)) {
            options.indices.chunked(columns).forEach { indices ->
                Row(Modifier.fillMaxWidth(), horizontalArrangement = Arrangement.spacedBy(effortGap)) {
                    indices.forEach { index ->
                        val weight = if (columns < options.size) 1f else (widths[index] + free.coerceAtLeast(0.dp) / columns).value
                        Option(index, Modifier.weight(weight))
                    }
                    repeat(columns - indices.size) { Spacer(Modifier.weight(1f)) }
                }
            }
        }
    }
}

@Composable
private fun ProviderChoice(
    title: String, selected: Boolean, enabled: Boolean, detail: String? = null,
    icon: @Composable () -> Unit = {}, onClick: () -> Unit,
) {
    Row(Modifier.fillMaxWidth().selectable(selected, enabled, onClick = onClick).heightIn(min = 46.dp)
        .padding(horizontal = 12.dp), verticalAlignment = Alignment.CenterVertically,
        horizontalArrangement = Arrangement.spacedBy(8.dp)) {
        icon()
        Column(Modifier.weight(1f)) {
            Text(title, color = if (enabled || selected) TalosColors.ink else TalosColors.muted)
            if (detail != null) Text(detail, fontSize = 12.sp, color = TalosColors.muted)
        }
        if (selected) Icon(Icons.Default.Check, null, tint = TalosColors.blue)
    }
}
