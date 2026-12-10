package app.perch.companion

import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.net.Uri
import android.os.Build
import android.provider.Settings
import android.text.format.DateUtils
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.animation.AnimatedContent
import androidx.compose.animation.AnimatedVisibility
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.RepeatMode
import androidx.compose.animation.core.animateDpAsState
import androidx.compose.animation.core.animateFloat
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.infiniteRepeatable
import androidx.compose.animation.core.rememberInfiniteTransition
import androidx.compose.animation.core.tween
import androidx.compose.animation.expandVertically
import androidx.compose.animation.fadeIn
import androidx.compose.animation.fadeOut
import androidx.compose.animation.shrinkVertically
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.foundation.ExperimentalFoundationApi
import androidx.compose.foundation.background
import androidx.compose.foundation.border
import androidx.compose.foundation.clickable
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.draganddrop.dragAndDropTarget
import androidx.compose.foundation.horizontalScroll
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.interaction.collectIsPressedAsState
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.BoxScope
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.statusBarsPadding
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.LazyListScope
import androidx.compose.foundation.lazy.LazyListState
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.lazy.rememberLazyListState
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.BasicTextField
import androidx.compose.material3.Icon
import androidx.compose.material3.Switch
import androidx.compose.material3.SwitchDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.derivedStateOf
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draganddrop.DragAndDropEvent
import androidx.compose.ui.draganddrop.DragAndDropTarget
import androidx.compose.ui.draganddrop.mimeTypes
import androidx.compose.ui.draganddrop.toAndroidDragEvent
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.drawBehind
import androidx.compose.ui.draw.drawWithContent
import androidx.compose.ui.draw.scale
import androidx.compose.ui.geometry.Offset
import androidx.compose.ui.graphics.BlurEffect
import androidx.compose.ui.graphics.Brush
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.TileMode
import androidx.compose.ui.graphics.drawscope.translate
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.graphics.layer.GraphicsLayer
import androidx.compose.ui.graphics.layer.drawLayer
import androidx.compose.ui.graphics.rememberGraphicsLayer
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.hapticfeedback.HapticFeedbackType
import androidx.compose.ui.layout.onGloballyPositioned
import androidx.compose.ui.layout.positionInRoot
import androidx.compose.ui.platform.LocalContext
import androidx.compose.ui.platform.LocalHapticFeedback
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.Dp
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.core.app.NotificationManagerCompat
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.LifecycleEventObserver
import androidx.lifecycle.compose.LocalLifecycleOwner
import kotlin.concurrent.thread

// ---------------- extra icons ----------------

object More {
    val back = icon("M15.41,7.41L14,6l-6,6 6,6 1.41,-1.41L10.83,12z")
    val chevron = icon("M10,6L8.59,7.41 13.17,12l-4.58,4.59L10,18l6,-6z")
    val trash = icon("M6,19c0,1.1 0.9,2 2,2h8c1.1,0 2,-0.9 2,-2V7H6v12zM19,4h-3.5l-1,-1h-5l-1,1H5v2h14V4z")
    val qr = icon("M3,11h8V3H3v8zm2,-6h4v4H5V5zM3,21h8v-8H3v8zm2,-6h4v4H5v-4zM13,3v8h8V3h-8zm6,6h-4V5h4v4zM19,19h2v2h-2zM13,13h2v2h-2zM15,15h2v2h-2zM13,17h2v2h-2zM15,19h2v2h-2zM17,17h2v2h-2zM17,13h2v2h-2zM19,15h2v2h-2z")
    val bolt = icon("M7,2v11h3v9l7,-12h-4l4,-8z")
}

// ---------------- glass: real backdrop blur of what scrolls behind ----------------

/** What the content looked like this frame, recorded so glass surfaces can blur it. */
val LocalBackdrop = androidx.compose.runtime.staticCompositionLocalOf<GraphicsLayer?> { null }

/**
 * Frosted glass like One UI / iOS: the content behind is drawn again under this surface,
 * blurred (Android 12+), with a translucent tint and a hairline rim. Older phones get a solid
 * translucent fill.
 */
@Composable
fun Glass(shape: Shape, modifier: Modifier = Modifier, strong: Boolean = false, content: @Composable BoxScope.() -> Unit) {
    val p = P.current
    val layer = LocalBackdrop.current
    var at by remember { mutableStateOf(Offset.Zero) }
    val blur = Build.VERSION.SDK_INT >= 31 && layer != null
    Box(modifier.onGloballyPositioned { at = it.positionInRoot() }.clip(shape)) {
        if (blur) {
            Box(
                Modifier.matchParentSize()
                    .graphicsLayer { renderEffect = BlurEffect(70f, 70f, TileMode.Clamp) }
                    .drawBehind { translate(-at.x, -at.y) { drawLayer(layer!!) } },
            )
        }
        Box(Modifier.matchParentSize().background(p.card.copy(alpha = if (blur) (if (strong) 0.72f else 0.55f) else 0.95f)))
        Box(Modifier.matchParentSize().border(0.6.dp, Color.White.copy(alpha = 0.14f), shape))
        content()
    }
}

/** Round glass button (back, actions), springs down when pressed. */
@Composable
fun GlassButton(v: ImageVector, tint: Color = P.current.label, onClick: () -> Unit) {
    val src = remember { MutableInteractionSource() }
    val pressed by src.collectIsPressedAsState()
    val s by animateFloatAsState(if (pressed) 0.88f else 1f, snappy(), label = "gb")
    Glass(CircleShape, Modifier.size(40.dp).scale(s).clickable(src, null, onClick = onClick)) {
        Box(Modifier.matchParentSize(), contentAlignment = Alignment.Center) { Glyph(v, tint, 22.dp) }
    }
}

// ---------------- the shell ----------------

private enum class Tab(val title: String, val icon: ImageVector) {
    Home("Home", Icons.home), History("History", Icons.history), Settings("Settings", Icons.gear)
}

@Composable
fun App(scan: () -> Unit) {
    val p = P.current
    var tab by remember { mutableStateOf(Tab.Home) }
    var detail by remember { mutableStateOf<String?>(null) }
    var state by remember { mutableStateOf(Link.state) }
    var tick by remember { mutableIntStateOf(0) }
    DisposableEffect(Unit) {
        val w: () -> Unit = { state = Link.state; tick++ }
        val h: () -> Unit = { tick++ }
        Link.watch(w)
        History.watch(h)
        onDispose { Link.unwatch(w); History.unwatch(h) }
    }
    val owner = LocalLifecycleOwner.current
    DisposableEffect(owner) {
        val o = LifecycleEventObserver { _, e -> if (e == Lifecycle.Event.ON_RESUME) { state = Link.state; tick++ } }
        owner.lifecycle.addObserver(o)
        onDispose { owner.lifecycle.removeObserver(o) }
    }
    BackHandler(enabled = detail != null || tab != Tab.Home) {
        if (detail != null) detail = null else tab = Tab.Home
    }
    val backdrop = rememberGraphicsLayer()
    Box(Modifier.fillMaxSize().background(p.bg)) {
        // Everything that scrolls is recorded, so the glass bars can blur it.
        Box(Modifier.fillMaxSize().drawWithContent { backdrop.record { this@drawWithContent.drawContent() }; drawLayer(backdrop) }) {
            androidx.compose.runtime.CompositionLocalProvider(LocalBackdrop provides null) {
                AnimatedContent(
                    targetState = tab to detail,
                    transitionSpec = {
                        val deeper = targetState.second != null && initialState.second == null
                        val shallower = targetState.second == null && initialState.second != null
                        when {
                            deeper -> slideInHorizontally(snappy()) { it / 3 } + fadeIn(tween(180)) togetherWith slideOutHorizontally(snappy()) { -it / 6 } + fadeOut(tween(120))
                            shallower -> slideInHorizontally(snappy()) { -it / 6 } + fadeIn(tween(180)) togetherWith slideOutHorizontally(snappy()) { it / 3 } + fadeOut(tween(120))
                            else -> fadeIn(tween(200)) togetherWith fadeOut(tween(120))
                        }
                    },
                    label = "screen",
                ) { (t, d) ->
                    when {
                        d == "alwayson" -> AlwaysOnScreen(tick) { detail = null }
                        t == Tab.Home -> HomeScreen(state, tick, scan) { tab = Tab.History }
                        t == Tab.History -> HistoryScreen(tick)
                        else -> SettingsScreen(state, tick) { detail = it }
                    }
                }
            }
        }
        androidx.compose.runtime.CompositionLocalProvider(LocalBackdrop provides backdrop) {
            TopBars()
            FloatingTabBar(tab, Modifier.align(Alignment.BottomCenter)) { tab = it; detail = null }
        }
    }
}

/** Shared compact-bar state: each screen publishes its title and whether it has scrolled. */
private object Bar {
    var title by mutableStateOf("")
    var visible by mutableStateOf(false)
    var back by mutableStateOf<(() -> Unit)?>(null)
}

@Composable
private fun TopBars() {
    val a by animateFloatAsState(if (Bar.visible) 1f else 0f, tween(180), label = "bar")
    if (a > 0.01f) {
        Glass(RoundedCornerShape(0.dp), Modifier.fillMaxWidth().graphicsLayer { alpha = a }, strong = true) {
            Row(Modifier.fillMaxWidth().statusBarsPadding().height(48.dp).padding(horizontal = 12.dp), verticalAlignment = Alignment.CenterVertically) {
                Box(Modifier.width(48.dp)) { Bar.back?.let { b -> GlassButton(More.back, onClick = b) } }
                Text(Bar.title, Modifier.weight(1f), color = P.current.label, fontSize = 17.sp, fontWeight = FontWeight.SemiBold, textAlign = TextAlign.Center)
                Spacer(Modifier.width(48.dp))
            }
        }
    }
}

/** iOS 26-style floating tab bar: a glass capsule with a sliding selection pill. */
@Composable
private fun FloatingTabBar(current: Tab, modifier: Modifier, pick: (Tab) -> Unit) {
    val p = P.current
    val haptic = LocalHapticFeedback.current
    val item = 92.dp
    val x by animateDpAsState(item * current.ordinal, snappy(), label = "pill")
    Box(modifier.navigationBarsPadding().padding(bottom = 12.dp)) {
        Glass(RoundedCornerShape(36.dp), Modifier.height(66.dp).width(item * 3 + 12.dp), strong = true) {
            Box(Modifier.padding(6.dp).offset(x = x).size(item, 54.dp).clip(RoundedCornerShape(28.dp)).background(p.label.copy(alpha = 0.09f)))
            Row(Modifier.padding(6.dp)) {
                for (t in Tab.entries) {
                    val on = t == current
                    val c by animateColorAsState(if (on) p.blue else p.secondary, tween(180), label = "tc")
                    val src = remember { MutableInteractionSource() }
                    val pressed by src.collectIsPressedAsState()
                    val s by animateFloatAsState(if (pressed) 0.9f else 1f, snappy(), label = "ts")
                    Column(
                        Modifier.size(item, 54.dp).scale(s).clickable(src, null) {
                            if (!on) haptic.performHapticFeedback(HapticFeedbackType.TextHandleMove)
                            pick(t)
                        },
                        horizontalAlignment = Alignment.CenterHorizontally,
                        verticalArrangement = Arrangement.Center,
                    ) {
                        Glyph(t.icon, c, 25.dp)
                        Text(t.title, color = c, fontSize = 10.5.sp, fontWeight = FontWeight.SemiBold)
                    }
                }
            }
        }
    }
}

/** A screen: large title that hands over to the compact glass bar when scrolled. */
@Composable
private fun Screen(
    title: String,
    brand: Boolean = false,
    back: (() -> Unit)? = null,
    actions: @Composable () -> Unit = {},
    state: LazyListState = rememberLazyListState(),
    content: LazyListScope.() -> Unit,
) {
    val scrolled by remember { derivedStateOf { state.firstVisibleItemIndex > 0 || state.firstVisibleItemScrollOffset > 90 } }
    LaunchedEffect(scrolled, title, back) {
        Bar.title = title
        Bar.visible = scrolled
        Bar.back = back
    }
    LazyColumn(Modifier.fillMaxSize(), state = state, contentPadding = PaddingValues(bottom = 120.dp)) {
        item(key = "title") {
            Column(Modifier.fillMaxWidth().statusBarsPadding().padding(start = 20.dp, end = 16.dp, top = 8.dp, bottom = 6.dp)) {
                Row(Modifier.fillMaxWidth().height(44.dp), verticalAlignment = Alignment.CenterVertically) {
                    if (back != null) GlassButton(More.back, onClick = back)
                    Spacer(Modifier.weight(1f))
                    Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) { actions() }
                }
                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                    if (brand) {
                        Box(Modifier.size(34.dp).clip(RoundedCornerShape(10.dp)).background(BrandGradient), contentAlignment = Alignment.Center) {
                            Icon(painterResource(R.drawable.ic_stat_perch), contentDescription = null, modifier = Modifier.size(22.dp), tint = Color.White)
                        }
                    }
                    Text(title, color = P.current.label, fontSize = 34.sp, fontWeight = FontWeight.Bold)
                }
            }
        }
        content()
    }
}

// ---------------- building blocks ----------------

@Composable
private fun Group(header: String? = null, footer: String? = null, content: @Composable () -> Unit) {
    val p = P.current
    Column(Modifier.fillMaxWidth().padding(horizontal = 16.dp, vertical = 8.dp)) {
        if (header != null) Text(header.uppercase(), color = p.secondary, fontSize = 13.sp, modifier = Modifier.padding(start = 16.dp, bottom = 6.dp))
        Column(Modifier.fillMaxWidth().clip(RoundedCornerShape(16.dp)).background(p.card)) { content() }
        if (footer != null) Text(footer, color = p.secondary, fontSize = 13.sp, modifier = Modifier.padding(start = 16.dp, end = 16.dp, top = 6.dp))
    }
}

@Composable
private fun Divider(inset: Dp = 60.dp) = Box(Modifier.fillMaxWidth().padding(start = inset).height(0.5.dp).background(P.current.separator))

@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun Cell(onClick: (() -> Unit)? = null, onLongClick: (() -> Unit)? = null, content: @Composable () -> Unit) {
    val src = remember { MutableInteractionSource() }
    val pressed by src.collectIsPressedAsState()
    val bg by animateColorAsState(if (pressed) P.current.fill else Color.Transparent, tween(if (pressed) 0 else 260), label = "cp")
    Box(
        Modifier.fillMaxWidth().background(bg).then(
            if (onClick != null || onLongClick != null) Modifier.combinedClickable(src, null, onClick = { onClick?.invoke() }, onLongClick = onLongClick) else Modifier,
        ).padding(horizontal = 16.dp, vertical = 12.dp),
    ) { content() }
}

@Composable
private fun Tile(v: ImageVector, c: Color) =
    Box(Modifier.size(32.dp).clip(RoundedCornerShape(9.dp)).background(c), contentAlignment = Alignment.Center) { Glyph(v, Color.White, 19.dp) }

@Composable
private fun RowLine(icon: ImageVector, tint: Color, title: String, value: String? = null, chevron: Boolean = false, onClick: (() -> Unit)? = null) {
    val p = P.current
    Cell(onClick) {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Tile(icon, tint)
            Spacer(Modifier.width(14.dp))
            Text(title, color = p.label, fontSize = 17.sp, modifier = Modifier.weight(1f), maxLines = 1, overflow = TextOverflow.Ellipsis)
            if (value != null) Text(value, color = p.secondary, fontSize = 15.sp, maxLines = 1)
            if (chevron) Glyph(More.chevron, p.tertiary, 22.dp)
        }
    }
}

@Composable
private fun ToggleLine(icon: ImageVector, tint: Color, title: String, on: Boolean, change: (Boolean) -> Unit) {
    val p = P.current
    Cell {
        Row(verticalAlignment = Alignment.CenterVertically) {
            Tile(icon, tint)
            Spacer(Modifier.width(14.dp))
            Text(title, color = p.label, fontSize = 17.sp, modifier = Modifier.weight(1f))
            Switch(
                checked = on,
                onCheckedChange = change,
                colors = SwitchDefaults.colors(checkedTrackColor = p.green, checkedThumbColor = Color.White, uncheckedTrackColor = p.fill, uncheckedThumbColor = Color.White, uncheckedBorderColor = Color.Transparent),
            )
        }
    }
}

@Composable
private fun PrimaryButton(text: String, modifier: Modifier = Modifier, onClick: () -> Unit) {
    val p = P.current
    val src = remember { MutableInteractionSource() }
    val pressed by src.collectIsPressedAsState()
    val s by animateFloatAsState(if (pressed) 0.96f else 1f, snappy(), label = "pb")
    Box(modifier.scale(s).height(52.dp).clip(RoundedCornerShape(16.dp)).background(p.blue).clickable(src, null, onClick = onClick), contentAlignment = Alignment.Center) {
        Text(text, color = Color.White, fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
    }
}

// ---------------- Home ----------------

@Composable
private fun Island(state: Link.State, tick: Int) {
    val p = P.current
    val name = remember(state, tick) { Link.pcName }
    val connected = state == Link.State.Connected
    val width by animateDpAsState(
        when (state) {
            Link.State.Connected -> 320.dp
            Link.State.Searching, Link.State.Pairing -> 250.dp
            Link.State.Unpaired -> 176.dp
        },
        snappy(), label = "iw",
    )
    val dot by animateColorAsState(
        when (state) {
            Link.State.Connected -> p.green
            Link.State.Searching -> p.orange
            Link.State.Pairing -> p.blue
            Link.State.Unpaired -> Color(0xFF8E8E93)
        },
        tween(350), label = "id",
    )
    val pulse by rememberInfiniteTransition(label = "pl").animateFloat(0.35f, 1f, infiniteRepeatable(tween(900), RepeatMode.Reverse), label = "pa")
    Box(Modifier.fillMaxWidth().padding(vertical = 8.dp), contentAlignment = Alignment.Center) {
        Row(
            Modifier.width(width).height(56.dp).clip(RoundedCornerShape(28.dp)).background(Color.Black)
                .border(0.75.dp, Color.White.copy(alpha = 0.14f), RoundedCornerShape(28.dp)).padding(horizontal = 18.dp),
            verticalAlignment = Alignment.CenterVertically,
        ) {
            Box(Modifier.size(10.dp).clip(CircleShape).background(dot.copy(alpha = if (connected) 1f else pulse)))
            Spacer(Modifier.width(12.dp))
            Column(Modifier.weight(1f)) {
                Text(
                    when (state) {
                        Link.State.Connected -> name
                        Link.State.Searching -> "Looking for $name"
                        Link.State.Pairing -> "Pairing…"
                        Link.State.Unpaired -> "Not paired"
                    },
                    color = Color.White, fontSize = 15.sp, fontWeight = FontWeight.SemiBold, maxLines = 1, overflow = TextOverflow.Ellipsis,
                )
                if (connected) Text("Connected · in sync", color = Color(0x99FFFFFF), fontSize = 12.sp, maxLines = 1)
            }
        }
    }
}

@Composable
private fun HomeScreen(state: Link.State, tick: Int, scan: () -> Unit, seeAll: () -> Unit) {
    val p = P.current
    val ctx = LocalContext.current
    val activity = ctx as? ComponentActivity
    val pick = rememberLauncherForActivityResult(ActivityResultContracts.OpenMultipleDocuments()) { uris ->
        if (uris.isNotEmpty() && activity != null) send(activity, uris)
    }
    var recent by remember { mutableStateOf(emptyList<Item>()) }
    LaunchedEffect(tick) { recent = History.list(ctx, "", 5) }
    Screen("Perch", brand = true, actions = { GlassButton(More.qr, P.current.blue, scan) }) {
        item { Island(state, tick) }
        if (state == Link.State.Unpaired) {
            item {
                Group {
                    Column(Modifier.padding(20.dp), verticalArrangement = Arrangement.spacedBy(14.dp)) {
                        Text("Pair with your PC", color = p.label, fontSize = 20.sp, fontWeight = FontWeight.SemiBold)
                        Text("On the PC: Perch Settings → Phone & sharing → Pair a phone. Then scan the code.", color = p.secondary, fontSize = 15.sp)
                        PrimaryButton("Scan pairing code", Modifier.fillMaxWidth(), scan)
                    }
                }
            }
        } else {
            item { DropZone(state == Link.State.Connected, { pick.launch(arrayOf("*/*")) }) { uris -> if (activity != null) send(activity, uris) } }
            item {
                Row(Modifier.padding(horizontal = 16.dp, vertical = 6.dp), horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                    QuickAction(Icons.copy, p.blue, "Send clipboard", Modifier.weight(1f)) { activity?.let { sendClipboardNow(it) } }
                    QuickAction(Icons.upload, p.orange, "Send files", Modifier.weight(1f)) { pick.launch(arrayOf("*/*")) }
                }
            }
            if (recent.isNotEmpty()) {
                item {
                    Row(Modifier.fillMaxWidth().padding(start = 32.dp, end = 32.dp, top = 16.dp, bottom = 2.dp), verticalAlignment = Alignment.Bottom) {
                        Text("RECENT", color = p.secondary, fontSize = 13.sp, modifier = Modifier.weight(1f))
                        Text("See all", color = p.blue, fontSize = 15.sp, modifier = Modifier.clickable(onClick = seeAll))
                    }
                }
                item {
                    Group {
                        recent.forEachIndexed { i, it ->
                            if (i > 0) Divider()
                            HistoryRow(it)
                        }
                    }
                }
            }
        }
    }
}

@Composable
private fun QuickAction(v: ImageVector, tint: Color, label: String, modifier: Modifier, onClick: () -> Unit) {
    val p = P.current
    val src = remember { MutableInteractionSource() }
    val pressed by src.collectIsPressedAsState()
    val s by animateFloatAsState(if (pressed) 0.95f else 1f, snappy(), label = "qa")
    Column(
        modifier.scale(s).clip(RoundedCornerShape(18.dp)).background(p.card).clickable(src, null, onClick = onClick).padding(16.dp),
        verticalArrangement = Arrangement.spacedBy(10.dp),
    ) {
        Tile(v, tint)
        Text(label, color = p.label, fontSize = 15.sp, fontWeight = FontWeight.SemiBold)
    }
}

/** Drop files here (split screen) or tap to choose. Lifts while a drag hovers. */
@OptIn(ExperimentalFoundationApi::class)
@Composable
private fun DropZone(enabled: Boolean, choose: () -> Unit, dropped: (List<Uri>) -> Unit) {
    val p = P.current
    val activity = LocalContext.current as? ComponentActivity
    var over by remember { mutableStateOf(false) }
    val lift by animateFloatAsState(if (over) 1.03f else 1f, snappy(), label = "lift")
    val border by animateColorAsState(if (over) p.blue else p.separator, tween(160), label = "b")
    val target = remember {
        object : DragAndDropTarget {
            override fun onEntered(event: DragAndDropEvent) { over = true }
            override fun onExited(event: DragAndDropEvent) { over = false }
            override fun onEnded(event: DragAndDropEvent) { over = false }
            override fun onDrop(event: DragAndDropEvent): Boolean {
                over = false
                val e = event.toAndroidDragEvent()
                activity?.requestDragAndDropPermissions(e)
                val clip = e.clipData ?: return false
                val uris = (0 until clip.itemCount).mapNotNull { clip.getItemAt(it).uri }
                if (uris.isNotEmpty()) dropped(uris) else clip.getItemAt(0)?.text?.toString()?.let { Link.sendText(it) }
                return true
            }
        }
    }
    Box(Modifier.padding(horizontal = 16.dp, vertical = 8.dp)) {
        Column(
            Modifier.fillMaxWidth().scale(lift).clip(RoundedCornerShape(20.dp)).background(if (over) p.blue.copy(alpha = 0.08f) else p.card)
                .border(1.5.dp, border, RoundedCornerShape(20.dp))
                .dragAndDropTarget(shouldStartDragAndDrop = { enabled && it.mimeTypes().isNotEmpty() }, target = target)
                .clickable(enabled = enabled, onClick = choose)
                .padding(vertical = 28.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
        ) {
            Glyph(Icons.upload, if (enabled) p.blue else p.tertiary, 34.dp)
            Spacer(Modifier.height(8.dp))
            Text(if (over) "Drop to send" else "Drop files here", color = p.label, fontSize = 17.sp, fontWeight = FontWeight.SemiBold)
            Text(if (enabled) "or tap to choose" else "Waiting for your PC…", color = p.secondary, fontSize = 13.sp)
        }
    }
}

private fun send(a: ComponentActivity, uris: List<Uri>) {
    val items = a.outgoing(uris)
    if (items.isEmpty()) a.toast("Couldn't open that file") else Link.sendFiles(items)
}

private fun sendClipboardNow(a: ComponentActivity) {
    val text = a.getSystemService(ClipboardManager::class.java).primaryClip?.takeIf { it.itemCount > 0 }?.getItemAt(0)?.coerceToText(a)?.toString()
    a.toast(
        when {
            text.isNullOrEmpty() -> "The clipboard is empty"
            Link.sendClipboard(text) -> "Sent to ${Link.pcName}"
            else -> "Not connected to your PC"
        },
    )
}

// ---------------- History ----------------

private enum class Filter(val label: String) { All("All"), Clips("Clipboard"), Files("Files"), Shots("Screenshots"), FromPc("From PC"), ToPc("To PC") }

@Composable
private fun HistoryScreen(tick: Int) {
    val p = P.current
    val ctx = LocalContext.current
    var query by remember { mutableStateOf("") }
    var filter by remember { mutableStateOf(Filter.All) }
    var all by remember { mutableStateOf(emptyList<Item>()) }
    LaunchedEffect(tick, query) {
        val q = query
        thread { val l = History.list(ctx, q); android.os.Handler(android.os.Looper.getMainLooper()).post { all = l } }
    }
    val items = remember(all, filter) {
        all.filter {
            when (filter) {
                Filter.All -> true
                Filter.Clips -> it.kind == Item.Kind.Clip
                Filter.Files -> it.kind == Item.Kind.File
                Filter.Shots -> it.kind == Item.Kind.Screenshot
                Filter.FromPc -> it.incoming
                Filter.ToPc -> !it.incoming
            }
        }
    }
    val groups = remember(items) {
        items.groupBy {
            when {
                DateUtils.isToday(it.at) -> "Today"
                DateUtils.isToday(it.at + DateUtils.DAY_IN_MILLIS) -> "Yesterday"
                else -> "Earlier"
            }
        }
    }
    Screen("History", actions = { if (all.isNotEmpty()) GlassButton(More.trash, p.red) { History.clear(ctx) } }) {
        item(key = "search") {
            Row(
                Modifier.padding(horizontal = 16.dp, vertical = 4.dp).fillMaxWidth().height(40.dp).clip(RoundedCornerShape(12.dp)).background(p.fill).padding(horizontal = 10.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Glyph(Icons.search, p.secondary, 18.dp)
                Spacer(Modifier.width(6.dp))
                Box(Modifier.weight(1f)) {
                    if (query.isEmpty()) Text("Search", color = p.secondary, fontSize = 17.sp)
                    BasicTextField(query, { query = it }, singleLine = true, textStyle = TextStyle(color = p.label, fontSize = 17.sp), cursorBrush = SolidColor(p.blue), modifier = Modifier.fillMaxWidth())
                }
                AnimatedVisibility(query.isNotEmpty()) { Text("Clear", color = p.blue, fontSize = 15.sp, modifier = Modifier.clickable { query = "" }) }
            }
        }
        item(key = "filters") {
            Row(Modifier.horizontalScroll(rememberScrollState()).padding(horizontal = 16.dp, vertical = 8.dp), horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                for (f in Filter.entries) {
                    val on = f == filter
                    val bg by animateColorAsState(if (on) p.blue else p.fill, tween(160), label = "fc")
                    Text(
                        f.label,
                        color = if (on) Color.White else p.label,
                        fontSize = 14.sp,
                        fontWeight = FontWeight.SemiBold,
                        modifier = Modifier.clip(RoundedCornerShape(18.dp)).background(bg).clickable { filter = f }.padding(horizontal = 14.dp, vertical = 8.dp),
                    )
                }
            }
        }
        if (items.isEmpty()) {
            item(key = "empty") {
                Column(Modifier.fillMaxWidth().padding(top = 70.dp), horizontalAlignment = Alignment.CenterHorizontally) {
                    Glyph(Icons.history, p.tertiary, 44.dp)
                    Spacer(Modifier.height(10.dp))
                    Text(if (query.isEmpty() && filter == Filter.All) "Nothing yet" else "No matches", color = p.label, fontSize = 20.sp, fontWeight = FontWeight.SemiBold)
                    Text(if (query.isEmpty() && filter == Filter.All) "Copies and files you share show up here" else "Try another search or filter", color = p.secondary, fontSize = 15.sp)
                }
            }
        }
        for ((day, list) in groups) {
            item(key = "h-$day") { Text(day.uppercase(), color = p.secondary, fontSize = 13.sp, modifier = Modifier.animateItem().padding(start = 32.dp, top = 14.dp, bottom = 6.dp)) }
            items(list, key = { it.id }) { it ->
                val first = it == list.first()
                val last = it == list.last()
                val shape = RoundedCornerShape(if (first) 16.dp else 0.dp, if (first) 16.dp else 0.dp, if (last) 16.dp else 0.dp, if (last) 16.dp else 0.dp)
                Column(Modifier.animateItem().padding(horizontal = 16.dp).clip(shape).background(p.card)) {
                    if (!first) Divider()
                    HistoryRow(it, deletable = true)
                }
            }
        }
    }
}

@Composable
private fun HistoryRow(it: Item, deletable: Boolean = false) {
    val p = P.current
    val ctx = LocalContext.current
    var menu by remember { mutableStateOf(false) }
    val (ic, tint) = when (it.kind) {
        Item.Kind.Clip -> Icons.copy to p.blue
        Item.Kind.File -> Icons.file to p.orange
        Item.Kind.Screenshot -> Icons.image to p.green
    }
    Column {
        Cell(onClick = { open(ctx, it) }, onLongClick = if (deletable) ({ menu = !menu }) else null) {
            Row(verticalAlignment = Alignment.CenterVertically) {
                Tile(ic, tint)
                Spacer(Modifier.width(14.dp))
                Column(Modifier.weight(1f)) {
                    Text(it.text.replace('\n', ' '), color = p.label, fontSize = 16.sp, maxLines = 2, overflow = TextOverflow.Ellipsis)
                    Row(verticalAlignment = Alignment.CenterVertically) {
                        Glyph(if (it.incoming) Icons.down else Icons.up, p.secondary, 12.dp)
                        Spacer(Modifier.width(3.dp))
                        Text(
                            (if (it.incoming) "From PC" else "To PC") + " · " +
                                (if (System.currentTimeMillis() - it.at < 60_000) "Just now" else DateUtils.getRelativeTimeSpanString(it.at, System.currentTimeMillis(), DateUtils.MINUTE_IN_MILLIS)) +
                                (if (it.size > 0) " · " + android.text.format.Formatter.formatShortFileSize(ctx, it.size) else ""),
                            color = p.secondary, fontSize = 13.sp, maxLines = 1,
                        )
                    }
                }
            }
        }
        AnimatedVisibility(menu, enter = expandVertically(snappy()) + fadeIn(), exit = shrinkVertically(snappy()) + fadeOut()) {
            Row(Modifier.fillMaxWidth().padding(start = 62.dp, bottom = 12.dp), horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                if (it.kind == Item.Kind.Clip) Chip("Copy", p.blue) { copy(ctx, it.text); menu = false }
                if (it.kind == Item.Kind.Clip) Chip("Send again", p.blue) { Link.sendClipboard(it.text); menu = false }
                Chip("Delete", p.red) { History.delete(ctx, it.id); menu = false }
            }
        }
    }
}

@Composable
private fun Chip(text: String, c: Color, onClick: () -> Unit) =
    Text(text, color = c, fontSize = 14.sp, fontWeight = FontWeight.SemiBold, modifier = Modifier.clip(RoundedCornerShape(14.dp)).background(c.copy(alpha = 0.12f)).clickable(onClick = onClick).padding(horizontal = 12.dp, vertical = 6.dp))

private fun copy(c: Context, text: String) {
    Link.lastClip = text
    c.getSystemService(ClipboardManager::class.java).setPrimaryClip(ClipData.newPlainText("Perch", text))
}

private fun open(c: Context, it: Item) {
    when {
        it.kind == Item.Kind.Clip -> {
            copy(c, it.text)
            if (Build.VERSION.SDK_INT < 33) android.widget.Toast.makeText(c, "Copied", android.widget.Toast.LENGTH_SHORT).show()
        }
        it.uri != null -> runCatching {
            c.startActivity(Intent(Intent.ACTION_VIEW).setDataAndType(Uri.parse(it.uri), Downloads.mime(it.text)).addFlags(Intent.FLAG_GRANT_READ_URI_PERMISSION))
        }
    }
}

// ---------------- Settings: short rows; details one tap away ----------------

@Composable
private fun SettingsScreen(state: Link.State, tick: Int, openDetail: (String) -> Unit) {
    val p = P.current
    val ctx = LocalContext.current
    var autoClip by remember(tick) { mutableStateOf(Prefs.autoClip(ctx)) }
    var shots by remember(tick) { mutableStateOf(Prefs.screenshots(ctx) && Screenshots.allowed(ctx)) }
    val listener = remember(tick) { NotificationManagerCompat.getEnabledListenerPackages(ctx).contains(ctx.packageName) }
    var notifs by remember(tick) { mutableStateOf(listener && Prefs.notifications(ctx)) }
    val askPhotos = rememberLauncherForActivityResult(ActivityResultContracts.RequestPermission()) { ok ->
        Prefs.setScreenshots(ctx, ok)
        shots = ok
        LinkService.start(ctx)
    }
    Screen("Settings") {
        if (state != Link.State.Unpaired) {
            item {
                Group {
                    Cell {
                        Row(verticalAlignment = Alignment.CenterVertically) {
                            Box(Modifier.size(32.dp).clip(RoundedCornerShape(9.dp)).background(Color.Black), contentAlignment = Alignment.Center) {
                                Box(Modifier.size(18.dp, 7.dp).clip(RoundedCornerShape(4.dp)).background(if (state == Link.State.Connected) p.green else p.orange))
                            }
                            Spacer(Modifier.width(14.dp))
                            Column(Modifier.weight(1f)) {
                                Text(Link.pcName, color = p.label, fontSize = 17.sp, maxLines = 1, overflow = TextOverflow.Ellipsis)
                                Text(if (state == Link.State.Connected) "Connected" else "Not connected", color = p.secondary, fontSize = 13.sp)
                            }
                        }
                    }
                }
            }
        }
        item {
            Group("Sync") {
                ToggleLine(Icons.copy, p.blue, "Clipboard", autoClip) {
                    Prefs.setAutoClip(ctx, it)
                    autoClip = it
                    LinkService.start(ctx)
                }
                Divider()
                ToggleLine(Icons.image, p.green, "Screenshots", shots) {
                    if (it && !Screenshots.allowed(ctx)) askPhotos.launch(Screenshots.permission()) else {
                        Prefs.setScreenshots(ctx, it)
                        shots = it
                        LinkService.start(ctx)
                    }
                }
                Divider()
                ToggleLine(More.bolt, p.orange, "Notifications on PC", notifs) {
                    if (it && !listener) ctx.startActivity(Intent(Settings.ACTION_NOTIFICATION_LISTENER_SETTINGS)) else {
                        Prefs.setNotifications(ctx, it)
                        notifs = it
                    }
                }
                Divider()
                RowLine(Icons.copy, Color(0xFF5E5CE6), "Always-on clipboard", if (AutoClip.ready(ctx)) "On" else "Off", chevron = true) { openDetail("alwayson") }
            }
        }
        if (state != Link.State.Unpaired) {
            item { Group { Cell(onClick = { Link.forget(); LinkService.stop(ctx) }) { Text("Forget this PC", color = p.red, fontSize = 17.sp) } } }
        }
        item {
            val v = remember { runCatching { ctx.packageManager.getPackageInfo(ctx.packageName, 0).versionName }.getOrNull() ?: "" }
            Text("Perch $v", color = p.tertiary, fontSize = 13.sp, modifier = Modifier.fillMaxWidth().padding(24.dp), textAlign = TextAlign.Center)
        }
    }
}

@Composable
private fun AlwaysOnScreen(tick: Int, back: () -> Unit) {
    val p = P.current
    val ctx = LocalContext.current
    val reads = remember(tick) { AutoClip.canRead(ctx) }
    val overlay = remember(tick) { AutoClip.canOverlay(ctx) }
    Screen("Always-on", back = back) {
        item {
            Text(
                "Copies from any app reach your PC, even with Perch closed.",
                color = p.secondary, fontSize = 15.sp, modifier = Modifier.padding(horizontal = 32.dp, vertical = 4.dp),
            )
        }
        item {
            Group(footer = "Your PC grants the second one: plug the phone in by USB with USB debugging on, then on the PC open Perch → Settings → Phone & sharing → Always-on clipboard → Enable.") {
                RowLine(Icons.gear, if (overlay) p.green else p.orange, "Display over other apps", if (overlay) "Allowed" else "Allow", chevron = !overlay) {
                    if (!overlay) ctx.startActivity(Intent(Settings.ACTION_MANAGE_OVERLAY_PERMISSION, Uri.parse("package:${ctx.packageName}")))
                }
                Divider()
                RowLine(Icons.history, if (reads) p.green else p.orange, "Permission from your PC", if (reads) "Granted" else "Not yet")
            }
        }
        if (!reads) {
            item {
                Group(footer = "Or run this on a PC with Android's adb tool.") {
                    Cell(onClick = { copy(ctx, AutoClip.adbCommand(ctx)); android.widget.Toast.makeText(ctx, "Copied", android.widget.Toast.LENGTH_SHORT).show() }) {
                        Text(AutoClip.adbCommand(ctx), color = p.blue, fontSize = 13.sp)
                    }
                }
            }
        }
        item {
            Text(
                "After a restart, Android asks once more to allow access to device logs: tap Allow.",
                color = p.secondary, fontSize = 13.sp, modifier = Modifier.padding(horizontal = 32.dp, vertical = 8.dp),
            )
        }
    }
}

/** The brand gradient from brand/perch-logo: Violet → Island Blue → Cyan, bottom-left to top-right. */
private val BrandGradient = Brush.linearGradient(
    0f to Color(0xFF7C3AED), 0.52f to Color(0xFF4F6BFF), 1f to Color(0xFF22D3EE),
    start = Offset(0f, Float.POSITIVE_INFINITY), end = Offset(Float.POSITIVE_INFINITY, 0f),
)
