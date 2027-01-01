package io.aide.android.ui

import androidx.compose.animation.core.animate
import androidx.compose.runtime.mutableIntStateOf
import androidx.compose.runtime.rememberCoroutineScope
import kotlinx.coroutines.Job
import androidx.compose.ui.semantics.heading
import androidx.compose.foundation.selection.selectableGroup
import androidx.compose.foundation.layout.safeDrawing
import androidx.compose.foundation.layout.only
import androidx.compose.foundation.layout.WindowInsetsSides
import androidx.compose.foundation.layout.Spacer
import androidx.compose.runtime.mutableFloatStateOf
import androidx.activity.compose.PredictiveBackHandler
import androidx.compose.ui.semantics.contentDescription
import androidx.compose.ui.semantics.semantics
import androidx.compose.foundation.border
import androidx.compose.foundation.layout.BoxWithConstraints
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.ui.draw.clip
import androidx.compose.ui.draw.shadow
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.vector.ImageVector
import kotlinx.coroutines.launch
import androidx.compose.animation.animateColorAsState
import androidx.compose.animation.core.animateFloatAsState
import androidx.compose.animation.core.tween
import androidx.compose.animation.togetherWith
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.fadeOut
import androidx.compose.animation.fadeIn
import androidx.compose.animation.core.VisibilityThreshold
import androidx.compose.animation.AnimatedContent
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.background
import androidx.compose.foundation.interaction.MutableInteractionSource
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.WindowInsets
import androidx.compose.foundation.layout.fillMaxHeight
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.heightIn
import androidx.compose.foundation.layout.navigationBars
import androidx.compose.foundation.layout.offset
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.widthIn
import androidx.compose.foundation.layout.windowInsetsPadding
import androidx.compose.foundation.selection.selectable
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.material3.Icon
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHostState
import androidx.compose.ui.graphics.graphicsLayer
import androidx.compose.ui.semantics.Role
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.IntOffset
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.CompositionLocalProvider
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateListOf
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.listSaver
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.saveable.rememberSaveableStateHolder
import androidx.compose.runtime.snapshots.SnapshotStateList
import kotlinx.serialization.Serializable
import kotlinx.serialization.json.Json
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import io.aide.android.connection.Link
import io.aide.android.model.AppModel

/** A page over the tabs. Kept as JSON across a configuration change or the process being recreated (see [pagesSaver]). */
@Serializable
sealed interface Route {
    @Serializable data class Session(val id: String, val initialTurn: Int = 0, val initialSeq: Long = 0, /** Gone on to by itself once this session's question was answered. */ val after: String = "") : Route
    /** One of a coding agent's own sessions, from its bot's page (工单 #76, #207): DSH's, Claude's, Antigravity's. */
    @Serializable data class DSHSession(val entry: io.aide.android.api.DSHSessionEntry) : Route
    @Serializable data class ClaudeSession(val entry: io.aide.android.api.ClaudeSessionEntry) : Route
    @Serializable data class AntigravitySession(val entry: io.aide.android.api.AntigravitySessionEntry, val initialTurn: Int = 0, val initialSeq: Long = 0) : Route
    /** A contact, from its bot's page (docs/personas.md); an empty one adds. */
    @Serializable data class EditContact(val persona: io.aide.android.api.Persona) : Route
    /** A bot's own page (工单 #57). */
    @Serializable data class Bot(val key: String) : Route
    /** A bot's settings, a page of their own from its page (工单 #97); focus "quota": opened at its auto-resume switch (工单 #293 跟进). */
    @Serializable data class BotSettings(val key: String, val focus: String = "") : Route
    /** A room of several bots (G2-b/c), and making one. */
    @Serializable data class Room(val machineId: String, val roomId: String) : Route
    @Serializable data object NewRoom : Route
}

/** 4 Fluent tabs (工单 #106): Home (overview + needs you + tasks) opens by default, then Bot, Machines, Settings. */
enum class Tab { Home, Bots, Devices, Settings }

private val routeJson = Json { ignoreUnknownKeys = true }

/** The pages over the tabs, saved as JSON so a rotation, a switch to dark or a new font size does not drop them. */
private val pagesSaver = listSaver<SnapshotStateList<Route>, String>(
    save = { pages -> pages.map { routeJson.encodeToString(Route.serializer(), it) } },
    restore = { saved -> mutableStateListOf<Route>().apply { saved.forEach { s -> runCatching { routeJson.decodeFromString(Route.serializer(), s) }.getOrNull()?.let(::add) } } },
)

/** What a page at [depth] keeps (its scroll, what was typed) while a page over it shows. */
private fun pageKey(depth: Int, route: Route) = "page:$depth:${route.hashCode()}"

/** The page shown over the tabs (none: the tabs), and how deep in the stack, so a transition knows forward from back. */
private data class PageAt(val route: Route?, val depth: Int)

@Composable
fun Root(model: AppModel) {
    val phase by model.phase.collectAsState()
    val snackbar = remember { SnackbarHostState() }
    LaunchedEffect(Unit) { model.messages.collect { launch { snackbar.showNotice(it) } } }
    Box(Modifier.fillMaxSize()) {
        Swap(phase, Modifier.fillMaxSize()) { phase -> when (phase) {
            AppModel.Phase.Starting -> Centered { ActivityIndicator(size = 28.dp) }
            AppModel.Phase.Failed -> Centered { Text(t("Aide could not start: ", "Aide 无法启动：") + model.startError) }
            AppModel.Phase.Onboarding -> Onboarding(model, snackbar)
            AppModel.Phase.Ready -> {
                // The bots' faces read their states from the sessions (工单 #83).
                val world by model.world.collectAsState()
                // The edits not saved on the pages shown (DiscardGuard): a notification tapped asks first (工单 #297 #40).
                val unsaved = remember { mutableStateListOf<Any>() }
                CompositionLocalProvider(LocalSessions provides world.sessions.values, LocalUnsavedEdits provides unsaved) { Home(model, snackbar) }
                NotificationAsk(model)
                BackgroundGuide(model)
                // An agent's doorbell, to approve (工单 #228): from its link, its notification or Needs You.
                val wakeOpen by model.wakeOpen.collectAsState()
                wakeOpen?.let { WakeSheet(model, it) }
            }
        } }
    }
}

@Composable
private fun Home(model: AppModel, snackbar: SnackbarHostState) {
    val world by model.world.collectAsState()
    // Opens on Home (首页) by default per owner's #106 decision (overrides #57).
    var tab by rememberSaveable { mutableStateOf(Tab.Home) }
    val stack = rememberSaveable(saver = pagesSaver) { mutableStateListOf() }
    // Each tab and each page keeps its scroll and what was picked while a page over it shows (back to Home lands
    // where it was); a page taken off drops what it kept.
    val saved = rememberSaveableStateHolder()
    // A tab's cards rise in once, not again each time the owner comes back to it.
    val risen = remember { mutableSetOf<Any>() }
    fun pop() {
        if (stack.isNotEmpty()) {
            val depth = stack.size
            saved.removeState(pageKey(depth, stack.removeAt(stack.lastIndex)))
        }
    }
    // Every page taken off, each dropping what it kept (工单 #297 #40), then route alone over the tabs: a notification
    // tapped, the machines asked for. A page being edited goes too, what it kept with it, as Back from the tabs would.
    fun resetTo(route: Route?) {
        while (stack.isNotEmpty()) pop()
        route?.let { stack.add(it) }
    }
    // An edit with changes not saved, on a page shown now (DiscardGuard, 工单 #297 #40): a notification tapped asks
    // first, as back does, rather than drop it unasked; kept editing, the notification's page is not opened.
    val leaveAllThen = rememberLeaveAll()
    fun open(route: Route) {
        model.opened()
        leaveAllThen { resetTo(route) }
    }
    // A page shown in another's place (a session continued, another topic of a room): what the old one kept goes.
    fun replaceTop(route: Route) {
        if (stack.isEmpty()) { stack.add(route); return }
        val depth = stack.size
        saved.removeState(pageKey(depth, stack[stack.lastIndex]))
        stack[stack.lastIndex] = route
    }
    // Back to the page under it, following the gesture (工单 #288: Android 14 and later preview it): the page on top
    // shrinks a little and moves aside as the back swipe goes, and comes back if it is let go. A page's own back (an
    // editor, a sheet) is registered after this, so it is asked first.
    // Let go, it eases back; gone through, it leaves from where the finger left it.
    var backProgress by remember { mutableFloatStateOf(0f) }
    var backDepth by remember { mutableIntStateOf(0) }
    val backScope = rememberCoroutineScope()
    val settle = remember { mutableStateOf<Job?>(null) }
    fun ease() { settle.value = backScope.launch { animate(backProgress, 0f, animationSpec = Motion.smooth()) { v, _ -> backProgress = v } } }
    PredictiveBackHandler(enabled = stack.isNotEmpty()) { progress ->
        try {
            progress.collect { settle.value?.cancel(); backDepth = stack.size; backProgress = it.progress }
            pop()
            ease()
        } catch (e: kotlinx.coroutines.CancellationException) {
            ease()
            throw e
        }
    }
    val still = reducedMotion()
    // Settings asked for (a notice's Update): its tab, over no page.
    LaunchedEffect(Unit) {
        model.toSettings.collect {
            leaveAllThen {
                while (stack.isNotEmpty()) pop()
                tab = Tab.Settings
            }
        }
    }
    // A notification tapped: what it is about.
    val opening by model.opening.collectAsState()
    LaunchedEffect(opening, world.watched, world.machines) {
        val o = opening ?: return@LaunchedEffect
        if (o.session.isNotEmpty()) {
            open(Route.Session(o.session))
            return@LaunchedEffect
        }
        // A bot's page (工单 #283: DSH's, where its plugin's new version is installed).
        if (o.bot.isNotEmpty()) {
            open(Route.Bot(o.bot))
            return@LaunchedEffect
        }
        if (o.room.isNotEmpty()) {
            if (!world.watched) return@LaunchedEffect
            val allRooms = world.machines.flatMap { it.status?.rooms.orEmpty() }
            val hit = world.rooms.firstOrNull { it.roomId == o.room } ?: allRooms.firstOrNull { it.roomId == o.room }
            if (hit != null) {
                val botKey = if (!hit.direct || hit.shadow) null
                else hit.members.firstOrNull { it.botKey.isNotEmpty() }?.botKey
                    ?: hit.members.firstOrNull { it.address.isNotEmpty() }?.let { "c:${it.address}" }
                open(if (!botKey.isNullOrEmpty()) Route.Bot(botKey) else Route.Room(hit.hostMachineId, hit.roomId))
            } else if (world.machines.isNotEmpty() && world.machines.none { it.syncing }) {
                model.opened()
            }
            return@LaunchedEffect
        }
        model.opened()
    }
    val doorbells by model.doorbells.collectAsState()
    val needs = world.asking.size + world.silentBridges.size + doorbells.count
    val updates = io.aide.android.model.pendingUpdates(world.machines).size
    // A tab picked from the side bar while pages show over the tabs: the pages go, as a tab tapped would show it.
    fun pickTab(to: Tab) {
        while (stack.isNotEmpty()) pop()
        tab = to
    }
    // Wide (a tablet, an unfolded phone, a phone on its side; 工单 #288, 所有者「改成侧栏」): the tabs as a side bar in their
    // order, beside what shows, and what shows no wider than reads well, centred.
    BoxWithConstraints(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) {
    val wide = maxWidth >= WIDE_AT
    Row(Modifier.fillMaxSize()) {
    if (wide) SideTabs(tab, needs, updates, ::pickTab)
    Box(Modifier.weight(1f).fillMaxHeight(), contentAlignment = Alignment.TopCenter) {
    Box(Modifier.widthIn(max = CONTENT_MAX).fillMaxSize()) {
    AnimatedContent(
        targetState = PageAt(stack.lastOrNull(), stack.size),
        transitionSpec = {
            val forward = targetState.depth > initialState.depth
            val slide = Motion.smooth(IntOffset.VisibilityThreshold)
            val dim = Motion.smooth<Float>()
            if (forward) {
                (slideInHorizontally(slide) { it }).togetherWith(slideOutHorizontally(slide) { -it / 3 } + fadeOut(dim, targetAlpha = 0.6f))
                    .apply { targetContentZIndex = 1f }
            } else {
                (slideInHorizontally(slide) { -it / 3 } + fadeIn(dim, initialAlpha = 0.6f)).togetherWith(slideOutHorizontally(slide) { it })
                    .apply { targetContentZIndex = -1f }
            }
        },
        contentKey = { it.depth to it.route },
        label = "page",
    ) { at ->
    val top = at.route
    if (top != null) {
        Box(
            Modifier.fillMaxSize().then(
                if (!still && at.depth == backDepth) {
                    Modifier.graphicsLayer {
                        val p = backProgress
                        scaleX = 1f - 0.08f * p
                        scaleY = 1f - 0.08f * p
                        translationX = p * 32.dp.toPx()
                        shape = RoundedCornerShape(Radius.Xl * p)
                        clip = p > 0f
                    }
                } else {
                    Modifier
                },
            ),
        ) {
        saved.SaveableStateProvider(pageKey(at.depth, top)) {
        when (top) {
            is Route.Session -> SessionPage(
                model, top.id, back = { pop() }, open = { replaceTop(Route.Session(it)) }, initialTurn = top.initialTurn, initialSeq = top.initialSeq,
                after = top.after, goOn = { replaceTop(Route.Session(it, after = top.id)) },
                openResumeSetting = { machineId, agent -> stack.add(Route.BotSettings("m:$machineId/$agent", focus = "quota")) },
            )
            is Route.DSHSession -> DSHSessionPage(model, top.entry, back = { pop() })
            is Route.ClaudeSession -> ClaudeSessionPage(model, top.entry, back = { pop() })
            is Route.AntigravitySession -> AntigravitySessionPage(model, top.entry, initialTurn = top.initialTurn, initialSeq = top.initialSeq, back = { pop() })
            is Route.Bot -> BotPage(
                model, top.key,
                openSession = { stack.add(Route.Session(it)) },
                edit = { stack.add(Route.EditContact(it)) },
                openDevices = { resetTo(null); tab = Tab.Devices },
                openOwn = { e ->
                    stack.add(
                        when (e) {
                            is OwnEntry.Dsh -> Route.DSHSession(e.entry)
                            is OwnEntry.Agy -> Route.AntigravitySession(e.entry)
                            is OwnEntry.Claude -> Route.ClaudeSession(e.entry)
                        },
                    )
                },
                openSettings = { stack.add(Route.BotSettings(top.key)) },
                openRoom = { stack.add(Route.Room(it.hostMachineId, it.roomId)) },
                openSearchHit = { hitEntry ->
                    val h = hitEntry.hit
                    if (h.isAppSession || h.sessionId !in world.sessions) {
                        stack.add(
                            Route.AntigravitySession(
                                io.aide.android.api.AntigravitySessionEntry(
                                    machineId = hitEntry.machineId,
                                    machineName = hitEntry.machineName,
                                    session = io.aide.android.api.AntigravitySession(sessionId = h.sessionId, title = h.title, cwd = h.cwd),
                                ),
                                initialTurn = h.turn,
                                initialSeq = h.eventSeq,
                            ),
                        )
                    } else {
                        stack.add(Route.Session(h.sessionId, initialTurn = h.turn, initialSeq = h.eventSeq))
                    }
                },
                back = { pop() },
            )
            is Route.BotSettings -> BotSettingsPage(model, top.key, edit = { stack.add(Route.EditContact(it)) }, openSession = { stack.add(Route.Session(it)) }, focus = top.focus, back = { pop() })
            is Route.EditContact -> ContactEditPage(model, top.persona) { pop() }
            is Route.Room -> RoomPage(model, top.machineId, top.roomId, openSession = { stack.add(Route.Session(it)) }, openTopic = { h, id -> replaceTop(Route.Room(h, id)) }, back = { pop() })
            Route.NewRoom -> NewRoomPage(model, opened = { r -> pop(); stack.add(Route.Room(r.hostMachineId, r.roomId)) }, back = { pop() })
        }
        }
        }
        return@AnimatedContent
    }
    // A floating tab bar (安卓重新设计稿 v1) whose soft pill springs to the picked tab.
    Box(Modifier.fillMaxSize().background(MaterialTheme.colorScheme.background)) {
    Scaffold(
        containerColor = Color.Transparent,
        snackbarHost = { IosSnackbarHost(snackbar) },
        bottomBar = {
            if (!wide) FloatingTabs(tab, needs, updates) { tab = it }
        },
    ) { pad ->
        AnimatedContent(
            targetState = tab,
            modifier = Modifier.padding(pad),
            transitionSpec = {
                // A little from the side the picked tab is on.
                val way = if (targetState.ordinal > initialState.ordinal) 1 else -1
                (fadeIn(tween(Motion.Medium, easing = Motion.EaseOut)) + slideInHorizontally(Motion.smooth(IntOffset.VisibilityThreshold)) { way * it / 16 })
                    .togetherWith(fadeOut(tween(Motion.Short, easing = Motion.EaseOut)) + slideOutHorizontally(Motion.smooth(IntOffset.VisibilityThreshold)) { -way * it / 16 })
            },
            label = "tab",
        ) { currentTab ->
            saved.SaveableStateProvider("tab:$currentTab") {
            CompositionLocalProvider(LocalRisen provides risen) {
            when (currentTab) {
                Tab.Home -> SessionsTab(model, openBot = { stack.add(Route.Bot(it)) }) { stack.add(Route.Session(it)) }
                Tab.Bots -> BotsTab(model, openRoom = { stack.add(Route.Room(it.hostMachineId, it.roomId)) }, newRoom = { stack.add(Route.NewRoom) }) { stack.add(Route.Bot(it)) }
                Tab.Devices -> DevicesTab(model, openSettings = { stack.add(Route.BotSettings(it)) }) { stack.add(Route.Session(it)) }
                Tab.Settings -> SettingsTab(model)
            }
            }
            }
        }
    }
    }
    }
    }
    }
    }
    }
}

/** Wider than this, the tabs are a side bar (工单 #288). */
private val WIDE_AT = 600.dp

/** The widest a page's content goes on a wide screen (工单 #288): lists, replies and cards stay readable, centred. */
private val CONTENT_MAX = 840.dp

/**
 * The tabs as a side bar on a wide screen (工单 #288): the same four, in the same order, with the same counts, the
 * picked one in the bar's soft blue.
 */
@Composable
private fun SideTabs(tab: Tab, needs: Int, updates: Int, pick: (Tab) -> Unit) {
    Column(
        Modifier.fillMaxHeight().width(216.dp).background(aide.card)
            .windowInsetsPadding(WindowInsets.safeDrawing.only(WindowInsetsSides.Vertical + WindowInsetsSides.Start))
            .padding(horizontal = 10.dp, vertical = 12.dp).selectableGroup(),
        verticalArrangement = Arrangement.spacedBy(4.dp),
    ) {
        Text("Aide", style = MaterialTheme.typography.titleLarge, fontWeight = FontWeight.SemiBold, modifier = Modifier.padding(start = 12.dp, top = 4.dp, bottom = 12.dp).semantics { heading() })
        SideItem(t("Home", "首页"), AideIcons.Home, tab == Tab.Home, badge = needs) { pick(Tab.Home) }
        SideItem("Bot", AideIcons.Bot, tab == Tab.Bots) { pick(Tab.Bots) }
        SideItem(t("Machines", "机器"), AideIcons.Machine, tab == Tab.Devices, badge = updates, blue = true) { pick(Tab.Devices) }
        SideItem(t("Settings", "设置"), AideIcons.Settings, tab == Tab.Settings) { pick(Tab.Settings) }
    }
    Box(Modifier.fillMaxHeight().width(1.dp).background(aide.separator))
}

@Composable
private fun SideItem(label: String, icon: ImageVector, picked: Boolean, badge: Int = 0, blue: Boolean = false, onClick: () -> Unit) {
    val tint by animateColorAsState(if (picked) aide.onAccentSubtle else aide.gray, tween(Motion.Medium, easing = Motion.EaseOut), label = "sideTint")
    Row(
        Modifier.fillMaxWidth().heightIn(min = 48.dp).clip(RoundedCornerShape(Radius.Tile)).easedFill(if (picked) aide.accentSubtle else aide.accentSubtle.copy(alpha = 0f))
            .selectable(picked, remember { MutableInteractionSource() }, Highlight(aide.pressed), role = Role.Tab, onClick = onClick)
            .padding(horizontal = 12.dp),
        verticalAlignment = Alignment.CenterVertically,
    ) {
        Icon(icon, null, Modifier.size(22.dp), tint = tint)
        Spacer(Modifier.width(12.dp))
        Text(label, color = tint, style = IosType.Label, fontWeight = FontWeight.SemiBold, modifier = Modifier.weight(1f))
        val count = lastOf(badge.takeIf { it > 0 })
        Appear(badge > 0) { TabBadge(count ?: 0, blue) }
    }
}

/** A tab's count: orange for what waits on the owner, blue ([blue]) for updates; said as what it counts (工单 #288). */
@Composable
private fun TabBadge(badge: Int, blue: Boolean, modifier: Modifier = Modifier) {
    Box(
        modifier.heightIn(min = 16.dp).widthIn(min = 16.dp).background(if (blue) aide.run else aide.orange, CircleShape).padding(horizontal = 4.dp)
            .semantics { contentDescription = if (blue) t("$badge can be updated", "$badge 项可以更新") else t("$badge need you", "$badge 项需要你处理") },
        contentAlignment = Alignment.Center,
    ) { Text("$badge", color = if (blue && !isSystemInDarkTheme()) Color.White else aide.onCaution, style = IosType.Badge, fontWeight = FontWeight.SemiBold) }
}

/** The floating tab bar: a rounded card a little above the bottom edge, the picked tab's pill springing between tabs. */
@Composable
private fun FloatingTabs(tab: Tab, needs: Int, updates: Int, pick: (Tab) -> Unit) {
    val tabs = listOf(Tab.Home, Tab.Bots, Tab.Devices, Tab.Settings)
    // Read as it is placed, not composed again each frame.
    val at = animateFloatAsState(tabs.indexOf(tab).toFloat(), Motion.lively(), label = "tabPill")
    Box(
        Modifier.fillMaxWidth().windowInsetsPadding(WindowInsets.navigationBars).padding(start = 12.dp, end = 12.dp, bottom = 10.dp, top = 4.dp)
            .shadow(10.dp, RoundedCornerShape(Radius.Bar), ambientColor = Color.Black.copy(alpha = 0.18f), spotColor = Color.Black.copy(alpha = 0.18f))
            .clip(RoundedCornerShape(Radius.Bar)).background(aide.card).border(1.dp, aide.cardEdge, RoundedCornerShape(Radius.Bar))
            .height(fontScaled(64.dp)).padding(6.dp),
    ) {
        BoxWithConstraints(Modifier.fillMaxSize()) {
            val w = maxWidth / tabs.size
            Box(Modifier.offset { IntOffset((w * at.value).roundToPx(), 0) }.width(w).fillMaxHeight().clip(RoundedCornerShape(Radius.Lg)).background(aide.accentSubtle))
        }
        Row(Modifier.fillMaxSize()) {
            TabItem(t("Home", "首页"), AideIcons.Home, tab == Tab.Home, badge = needs) { pick(Tab.Home) }
            TabItem("Bot", AideIcons.Bot, tab == Tab.Bots) { pick(Tab.Bots) }
            TabItem(t("Machines", "机器"), AideIcons.Machine, tab == Tab.Devices, badge = updates, blue = true) { pick(Tab.Devices) }
            TabItem(t("Settings", "设置"), AideIcons.Settings, tab == Tab.Settings) { pick(Tab.Settings) }
        }
    }
}

/** One tab: a 24dp line icon over an 11sp label, in the page's ink when picked; an orange count when something waits on the owner, a blue one ([blue]) for updates. */
@Composable
private fun androidx.compose.foundation.layout.RowScope.TabItem(label: String, icon: ImageVector, picked: Boolean, badge: Int = 0, blue: Boolean = false, onClick: () -> Unit) {
    val tint by animateColorAsState(if (picked) aide.onAccentSubtle else aide.gray, tween(Motion.Medium, easing = Motion.EaseOut), label = "tabTint")
    val lift = animateFloatAsState(if (picked) 1f else 0f, Motion.lively(), label = "tabLift")
    Column(
        Modifier.weight(1f).fillMaxHeight().clip(RoundedCornerShape(Radius.Lg)).selectable(picked, remember { MutableInteractionSource() }, Highlight(aide.pressed), role = Role.Tab, onClick = onClick),
        horizontalAlignment = Alignment.CenterHorizontally, verticalArrangement = Arrangement.Center,
    ) {
        Box {
            Icon(icon, null, Modifier.size(24.dp).graphicsLayer { scaleX = 1f + 0.08f * lift.value; scaleY = scaleX }, tint = tint)
            val count = lastOf(badge.takeIf { it > 0 })
            Appear(badge > 0, Modifier.align(Alignment.TopEnd).offset(x = 10.dp, y = (-5).dp)) { TabBadge(count ?: 0, blue) }
        }
        Text(label, color = tint, style = IosType.Micro, fontWeight = FontWeight.SemiBold, modifier = Modifier.padding(top = 2.dp))
    }
}

@Composable
fun Centered(content: @Composable () -> Unit) {
    Column(Modifier.fillMaxSize().padding(24.dp), verticalArrangement = Arrangement.Center, horizontalAlignment = Alignment.CenterHorizontally) {
        content()
    }
}

/** The quiet line under a page's title while what shows is not current. */
@Composable
fun SyncLine(model: AppModel) {
    val world by model.world.collectAsState()
    val link by model.link.collectAsState()
    val line = when {
        !world.watched -> t("Connecting to Aide…", "正在连接 Aide…") to Tone.Live
        link == Link.Disconnected -> t("Disconnected: no network", "已断开：没有网络") to Tone.Bad
        link == Link.Reconnecting -> t("Can’t reach the relay: reconnecting…", "无法连接中继：重连中…") to Tone.Warn
        world.machines.any { it.syncing } -> t("Updating…", "正在更新…") to Tone.Live
        else -> null
    }
    // The page under it moves down for it and back, in place of jumping.
    RevealOf(line) { (text, tone) -> SyncChip(text, tone) }
}
