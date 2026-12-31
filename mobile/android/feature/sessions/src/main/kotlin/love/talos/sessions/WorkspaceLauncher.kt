package love.talos.sessions

import androidx.compose.foundation.layout.*
import androidx.compose.foundation.clickable
import androidx.compose.foundation.background
import androidx.compose.foundation.verticalScroll
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.automirrored.filled.KeyboardArrowRight
import androidx.compose.material.icons.outlined.*
import androidx.compose.material.icons.filled.Close
import androidx.compose.material3.*
import androidx.compose.runtime.Composable
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.semantics.heading
import androidx.compose.ui.semantics.semantics
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.platform.LocalDensity
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import love.talos.ui.TalosColors
import love.talos.ui.stringResource

enum class WorkspaceTool(val title: Int, val icon: ImageVector) {
    PROJECTS(R.string.workspace_projects, Icons.Outlined.Folder),
    FILES(R.string.workspace_files, Icons.Outlined.FileCopy),
    PLUGINS(R.string.workspace_plugins, Icons.Outlined.Extension),
    MEMORY(R.string.workspace_memories, Icons.Outlined.Psychology),
    AUTOMATION(R.string.workspace_automation, Icons.Outlined.History),
    DEVICES(R.string.workspace_devices, Icons.Outlined.DesktopMac),
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun WorkspaceLauncher(dismiss: () -> Unit, settings: () -> Unit, select: (WorkspaceTool) -> Unit) {
    ModalBottomSheet(onDismissRequest = dismiss, containerColor = TalosColors.panel,
        sheetState = rememberModalBottomSheetState(skipPartiallyExpanded = true),
        shape = RoundedCornerShape(topStart = 30.dp, topEnd = 30.dp),
        dragHandle = { Spacer(Modifier.padding(top = 6.dp, bottom = 10.dp).size(40.dp, 4.dp).background(TalosColors.muted, CircleShape)) }) {
        Column(Modifier.verticalScroll(rememberScrollState()).padding(horizontal = 22.dp).padding(bottom = 14.dp)) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Text(stringResource(R.string.workspace_more_tools), Modifier.weight(1f).semantics { heading() },
                    fontWeight = FontWeight.Bold, fontSize = 20.sp)
                IconButton(dismiss) {
                    Icon(Icons.Default.Close, stringResource(R.string.attach_close),
                        Modifier.size(44.dp).background(TalosColors.light, CircleShape).padding(11.dp))
                }
            }
            BoxWithConstraints(Modifier.fillMaxWidth().padding(top = 18.dp, bottom = 16.dp)) {
                val columns = when {
                    maxWidth / LocalDensity.current.fontScale >= 290.dp -> 3
                    maxWidth / LocalDensity.current.fontScale >= 180.dp -> 2
                    else -> 1
                }
                Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                    WorkspaceTool.entries.chunked(columns).forEach { tools ->
                        Row(horizontalArrangement = Arrangement.spacedBy(10.dp), modifier = Modifier.height(IntrinsicSize.Min)) {
                            tools.forEach { tool ->
                                Surface({ select(tool) }, Modifier.weight(1f).fillMaxHeight(),
                                    shape = RoundedCornerShape(19.dp), color = TalosColors.light, contentColor = TalosColors.ink) {
                                    Column(Modifier.heightIn(min = 92.dp).padding(vertical = 12.dp, horizontal = 3.dp),
                                        horizontalAlignment = Alignment.CenterHorizontally,
                                        verticalArrangement = Arrangement.spacedBy(10.dp, Alignment.CenterVertically)) {
                                        Icon(tool.icon, null, Modifier.size(24.dp))
                                        Text(stringResource(tool.title), fontSize = 15.sp, fontWeight = FontWeight.Medium,
                                            textAlign = TextAlign.Center, letterSpacing = 0.sp)
                                    }
                                }
                            }
                        }
                    }
                }
            }
            HorizontalDivider(color = TalosColors.line)
            Row(Modifier.fillMaxWidth().clickable(onClick = settings).heightIn(min = 57.dp),
                horizontalArrangement = Arrangement.spacedBy(12.dp), verticalAlignment = Alignment.CenterVertically) {
                Icon(Icons.Outlined.Settings, null)
                Text(stringResource(R.string.pref_settings), Modifier.weight(1f), fontWeight = FontWeight.Medium)
                Icon(Icons.AutoMirrored.Filled.KeyboardArrowRight, null, Modifier.size(18.dp), tint = TalosColors.muted)
            }
        }
    }
}
