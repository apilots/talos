package love.talos.sessions

import android.content.ClipData
import androidx.compose.foundation.background
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.layout.*
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.filled.Check
import androidx.compose.material.icons.outlined.ContentCopy
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.Text
import androidx.compose.runtime.*
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.platform.ClipEntry
import androidx.compose.ui.platform.LocalClipboard
import love.talos.ui.stringResource
import androidx.compose.ui.text.*
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import love.talos.ui.TalosColors
import org.commonmark.ext.gfm.tables.TableBlock
import org.commonmark.ext.gfm.tables.TablesExtension
import org.commonmark.node.*
import org.commonmark.node.Text as MarkdownText
import org.commonmark.parser.Parser
import java.net.URI
import java.net.URISyntaxException

private val parser by lazy { Parser.builder().extensions(listOf(TablesExtension.create())).build() }

// Only bypass CommonMark for one unambiguous line. Lists, escapes, entities,
// rich inline syntax and multi-line blocks always use the existing parser.
internal fun isPlainReply(source: String): Boolean =
    source.firstOrNull()?.isLetter() == true && !source.last().isWhitespace() &&
        source.none { it in "\n\r\t`*_[]<>&\\~" }
private fun Node.children() = generateSequence(firstChild) { it.next }.toList()

internal fun isWebLink(value: String): Boolean = try {
    val url = URI(value)
    url.scheme?.lowercase() in setOf("http", "https") && !url.host.isNullOrEmpty()
} catch (_: URISyntaxException) {
    false
}

@Composable
internal fun AssistantMarkdown(source: String) {
    if (remember(source) { isPlainReply(source) }) {
        SelectionContainer {
            Text(source, color = TalosColors.ink, fontSize = 16.sp, lineHeight = 24.sp)
        }
        return
    }
    val document = remember(source) { parser.parse(source) }
    SelectionContainer { MarkdownBlocks(document) }
}

@Composable
private fun MarkdownBlocks(parent: Node, depth: Int = 0, task: Boolean = false) {
    Column(verticalArrangement = Arrangement.spacedBy(9.dp)) {
        for (block in parent.children()) {
            when (block) {
                is Heading, is org.commonmark.node.Paragraph -> {
                    val level = (block as? Heading)?.level
                    val size = when (level) { 1 -> 21; 2 -> 19; 3 -> 17; else -> 16 }
                    val content = inlineText(block)
                    Text(if (task && block == parent.firstChild) content.subSequence(4, content.length) else content, color = TalosColors.ink, fontSize = size.sp,
                        fontWeight = if (level == null) FontWeight.Normal else FontWeight.SemiBold,
                        lineHeight = (size + 8).sp)
                }
                is FencedCodeBlock -> CodeBlock(block.literal)
                is IndentedCodeBlock -> CodeBlock(block.literal)
                is ThematicBreak -> HorizontalDivider(color = TalosColors.line)
                is HtmlBlock -> Text(block.literal, color = TalosColors.dim)
                is TableBlock -> {
                    val rows = block.children().flatMap { it.children() }
                    val titles = rows.firstOrNull()?.children().orEmpty()
                    for (row in rows.drop(1)) {
                        Column {
                            for ((index, cell) in row.children().withIndex()) {
                                val label = titles.getOrNull(index)?.let { inlineText(it) }
                                val value = inlineText(cell)
                                Text(buildAnnotatedString {
                                    if (label != null) withStyle(SpanStyle(fontWeight = FontWeight.SemiBold)) {
                                        append(label)
                                        append("  ")
                                    }
                                    append(value)
                                }, color = TalosColors.ink, fontSize = 15.sp, lineHeight = 23.sp)
                            }
                        }
                    }
                }
                is BlockQuote -> if (depth < 12) {
                    Row(Modifier.height(IntrinsicSize.Min), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                        Spacer(Modifier.fillMaxHeight().width(3.dp).background(TalosColors.line))
                        MarkdownBlocks(block, depth + 1)
                    }
                }
                is ListBlock -> if (depth < 12) {
                    for ((index, item) in block.children().withIndex()) {
                        Row(horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            val paragraph = item.firstChild as? org.commonmark.node.Paragraph
                            val prefix = (paragraph?.firstChild as? MarkdownText)?.literal?.take(4)
                            val checkbox = when (prefix) {
                                "[ ] " -> "☐"
                                "[X] ", "[x] " -> "☑"
                                else -> null
                            }
                            val marker = checkbox ?: if (block is OrderedList) "${block.markerStartNumber + index}." else "•"
                            Text(marker, color = TalosColors.dim, fontSize = 16.sp, lineHeight = 24.sp)
                            MarkdownBlocks(item, depth + 1, task = checkbox != null)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun inlineText(block: Node): AnnotatedString {
    val link = TalosColors.blue
    val code = TalosColors.light
    return remember(block, link, code) { buildAnnotatedString { render(block, link, code) } }
}

// Render only text and styles. Never resolve generated images or interpret raw HTML.
private fun AnnotatedString.Builder.render(parent: Node, link: Color, code: Color, depth: Int = 0) {
    if (depth > 32) return
    for (node in parent.children()) {
        when (node) {
            is MarkdownText -> append(node.literal)
            is SoftLineBreak, is HardLineBreak -> append('\n')
            is HtmlInline -> append(if (node.literal.lowercase() in listOf("<br>", "<br/>", "<br />")) "\n" else node.literal)
            is Code -> withStyle(SpanStyle(fontFamily = FontFamily.Monospace, background = code)) { append(node.literal) }
            is StrongEmphasis -> withStyle(SpanStyle(fontWeight = FontWeight.Bold)) { render(node, link, code, depth + 1) }
            is Emphasis -> withStyle(SpanStyle(fontStyle = FontStyle.Italic)) { render(node, link, code, depth + 1) }
            is Link -> if (isWebLink(node.destination)) {
                withLink(LinkAnnotation.Url(node.destination, TextLinkStyles(SpanStyle(color = link)))) {
                    render(node, link, code, depth + 1)
                }
            } else render(node, link, code, depth + 1)
            is Image -> render(node, link, code, depth + 1)
        }
    }
}

@Composable
internal fun CodeBlock(code: String, styled: AnnotatedString = AnnotatedString(code.removeSuffix("\n"))) {
    Row(Modifier.fillMaxWidth().background(TalosColors.panel, RoundedCornerShape(12.dp)),
        verticalAlignment = Alignment.Top) {
        Text(styled, Modifier.weight(1f).horizontalScroll(rememberScrollState()).padding(12.dp),
            color = TalosColors.ink, fontSize = 13.sp, lineHeight = 20.sp, fontFamily = FontFamily.Monospace)
        CopyButton(code, R.string.execution_copy_code)
    }
}

@Composable
internal fun CopyButton(text: String, label: Int) {
    val clipboard = LocalClipboard.current
    val scope = rememberCoroutineScope()
    var copied by remember(text) { mutableStateOf(false) }
    LaunchedEffect(copied) {
        if (copied) {
            delay(1600)
            copied = false
        }
    }
    IconButton(onClick = {
        scope.launch {
            clipboard.setClipEntry(ClipEntry(ClipData.newPlainText(null, text)))
            copied = true
        }
    }) {
        Icon(if (copied) Icons.Filled.Check else Icons.Outlined.ContentCopy,
            stringResource(if (copied) R.string.execution_copied else label), Modifier.size(18.dp),
            tint = if (copied) TalosColors.green else TalosColors.muted)
    }
}
