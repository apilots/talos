package love.talos.sessions

import androidx.compose.foundation.background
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
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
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

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ProviderSheet(
    gateway: Gateway, computer: String, sessionId: String?, provider: String, options: ProviderOptions?,
    locked: Boolean, onOptions: (ProviderOptions) -> Unit, onDismiss: () -> Unit, agentId: String? = null,
) {
    val creating = sessionId == null
    var draft by remember(gateway, sessionId) { mutableStateOf(options ?: ProviderOptions(provider)) }
    val kind = if (creating) draft.provider else provider
    val scope = rememberCoroutineScope()
    var revision by remember { mutableIntStateOf(0) }
    var providers by remember(gateway) { mutableStateOf(emptyList<String>()) }
    var showProviders by remember { mutableStateOf(false) }
    var current by remember(gateway, sessionId, kind, agentId, revision) { mutableStateOf<ProviderSettings?>(null) }
    var catalog by remember(gateway, sessionId, kind, agentId, revision) { mutableStateOf<ProviderCatalog?>(null) }
    var failure by remember(gateway, sessionId, kind, agentId, revision) { mutableStateOf<Int?>(null) }
    var saving by remember { mutableStateOf(false) }
    var confirmation by remember(kind, current, locked) { mutableStateOf<ProviderChange.Permission?>(null) }
    val writable = !locked && !saving && failure == null
    LaunchedEffect(gateway, sessionId, kind, agentId, revision) {
        try {
            if (sessionId == null) {
                providers = gateway.providers()
                if (kind !in providers) {
                    failure = R.string.provider_unavailable
                    return@LaunchedEffect
                }
                val fresh = gateway.providerCatalog(kind)
                currentCoroutineContext().ensureActive()
                catalog = fresh
                val selected = draft.model?.let { old ->
                    fresh.models.firstOrNull { it.provider == old.provider && it.id == old.id }
                }
                draft = draft.copy(
                    model = selected,
                    effort = draft.effort?.takeIf { selected != null && it in selected.efforts } ?: selected?.defaultEffort,
                    permission = draft.permission?.takeIf { it in fresh.permissions },
                    defaultInput = fresh.defaultInput,
                )
                onOptions(draft)
            } else {
                val fresh = gateway.providerSettings(sessionId, kind, agentId)
                currentCoroutineContext().ensureActive()
                current = fresh
                catalog = fresh.catalog
            }
        } catch (e: TalosException) {
            failure = if (e.code == "providerAuthenticationRequired") R.string.provider_auth else R.string.provider_failed
        }
    }
    fun change(update: ProviderChange, confirmed: Boolean = false) {
        if (!writable || saving || catalog == null) return
        val previous = current
        val access = if (creating) draft.permission ?: catalog?.defaultPermission else previous?.effectivePermission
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
            if (saving) CircularProgressIndicator(Modifier.size(22.dp))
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
                val allowChange = creating && !locked && providers.isNotEmpty()
                Row(Modifier.fillMaxWidth().background(TalosColors.light, RoundedCornerShape(16.dp))
                    .clickable(allowChange) { showProviders = true }.padding(14.dp),
                    verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                    Text("Agent Provider", Modifier.weight(1f), color = TalosColors.muted)
                    ProviderIcon(kind, 24.dp)
                    Text(providerName(kind))
                    Icon(if (allowChange) Icons.Default.ExpandMore else Icons.Default.Lock,
                        if (allowChange) null else stringResource(R.string.provider_locked), Modifier.size(18.dp))
                }
                val problem = failure
                val available = catalog
                when {
                    problem != null -> {
                        Text(stringResource(problem), color = TalosColors.gold)
                        TextButton({ revision++ }) { Text(stringResource(R.string.chat_retry)) }
                    }
                    available == null -> CircularProgressIndicator()
                    else -> key(kind) {
                        val selected = if (creating) draft.model else current?.selected
                        val effort = if (creating) draft.effort else current?.effort
                        ProviderModels(available, selected, effort, creating, writable, { choice ->
                            if (choice == null && creating) {
                                draft = draft.copy(model = null, effort = null)
                                onOptions(draft)
                            } else if (choice != null) change(ProviderChange.Model(choice, choice.defaultEffort))
                        }) { value -> if (selected != null) change(ProviderChange.Model(selected, value)) }
                        if (agentId == null) {
                            val override = if (creating) draft.permission else current?.permission
                            val effective = override ?: available.defaultPermission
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
        val session = current?.title?.ifBlank { sessionId.orEmpty() }
            ?: stringResource(R.string.provider_new, providerName(kind))
        val message = when (pending.mode) {
            "approveForMe" -> R.string.provider_auto_desc
            else -> R.string.provider_full_desc
        }
        AlertDialog(onDismissRequest = { confirmation = null },
            title = { Text(stringResource(R.string.provider_confirm)) },
            text = { Text(stringResource(message, session, computer)) },
            dismissButton = { TextButton({ confirmation = null }) { Text(stringResource(R.string.pref_cancel)) } },
            confirmButton = {
                TextButton({ confirmation = null; change(pending, confirmed = true) }) {
                    Text(stringResource(R.string.provider_change), color = MaterialTheme.colorScheme.error)
                }
            })
    }
}

@Composable
internal fun ProviderModels(
    catalog: ProviderCatalog, selected: ProviderModel?, effort: String?, creating: Boolean, enabled: Boolean,
    select: (ProviderModel?) -> Unit, allowReset: Boolean = !creating, setEffort: (String?) -> Unit,
) {
    var expanded by remember { mutableStateOf(false) }
    var search by remember { mutableStateOf("") }
    val available = enabled && (creating || catalog.models.isNotEmpty())
    Row(Modifier.fillMaxWidth().background(TalosColors.light, RoundedCornerShape(16.dp))
        .clickable(available) { expanded = !expanded }.padding(14.dp), verticalAlignment = Alignment.CenterVertically) {
        Text(stringResource(R.string.provider_model), color = TalosColors.muted)
        Spacer(Modifier.width(12.dp))
        Text(selected?.name?.takeIf(String::isNotBlank) ?: stringResource(R.string.provider_default), Modifier.weight(1f))
        Icon(when {
            !available -> Icons.Default.Lock
            expanded -> Icons.Default.ExpandLess
            else -> Icons.Default.ExpandMore
        }, null)
    }
    if (available && expanded) {
        OutlinedTextField(search, { search = it }, Modifier.fillMaxWidth(), singleLine = true,
            placeholder = { Text(stringResource(R.string.provider_search)) })
        if (creating) ProviderChoice(stringResource(R.string.provider_default), selected == null, true) {
            expanded = false
            select(null)
        }
        val choices = catalog.models.filter {
            listOf(it.name, it.provider, it.id).any { field -> field.contains(search.trim(), ignoreCase = true) }
        }
        if (choices.isEmpty()) Text(stringResource(R.string.provider_empty), color = TalosColors.muted)
        choices.forEach { model ->
            ProviderChoice(model.name, model == selected, model != selected &&
                (model.reset != "required" || model.defaultEffort != null), detail = model.provider) {
                expanded = false
                select(model)
            }
        }
    }
    if (selected != null && selected in catalog.models && selected.efforts.isNotEmpty()) {
        Text(stringResource(R.string.provider_effort), color = TalosColors.muted)
        if (allowReset && selected.reset != "required") {
            ProviderChoice(stringResource(if (selected.reset == "inherit") R.string.provider_default else R.string.provider_off),
                effort == null, enabled && effort != null) { setEffort(null) }
        }
        selected.efforts.forEach { value ->
            ProviderChoice(if (selected.toggle) stringResource(R.string.provider_on) else effortLabel(value),
                effort == value, enabled && effort != value) { setEffort(value) }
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
