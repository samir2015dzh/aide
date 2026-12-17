package io.aide.android.ui

import androidx.compose.ui.graphics.Color
import androidx.compose.ui.graphics.SolidColor
import androidx.compose.ui.graphics.StrokeCap
import androidx.compose.ui.graphics.StrokeJoin
import androidx.compose.ui.graphics.vector.ImageVector
import androidx.compose.ui.graphics.vector.addPathNodes
import androidx.compose.ui.unit.dp

// Line icons (安卓重新设计稿 v1, 所有者 2026-12-11 确认): one set on a 24 grid, 1.6 stroke, round caps and joins —
// the desktop's line icons (icons.tsx) drawn at phone size, in place of Material's filled ones. Each is tinted by Icon.

private fun line(name: String, vararg paths: String, width: Float = 1.6f): ImageVector {
    val b = ImageVector.Builder(name, 24.dp, 24.dp, 24f, 24f)
    for (d in paths) b.addPath(
        pathData = addPathNodes(d), stroke = SolidColor(Color.Black), strokeLineWidth = width,
        strokeLineCap = StrokeCap.Round, strokeLineJoin = StrokeJoin.Round,
    )
    return b.build()
}

private fun solid(name: String, vararg paths: String): ImageVector {
    val b = ImageVector.Builder(name, 24.dp, 24.dp, 24f, 24f)
    for (d in paths) b.addPath(pathData = addPathNodes(d), fill = SolidColor(Color.Black))
    return b.build()
}

object AideIcons {
    val Home = line("Home", "M4 10.5L12 4l8 6.5V19a1 1 0 0 1-1 1h-4.5v-5h-5v5H5a1 1 0 0 1-1-1z")
    val Bot = line("Bot", "M7 6h10a4 4 0 0 1 4 4v4a4 4 0 0 1-4 4H7a4 4 0 0 1-4-4v-4a4 4 0 0 1 4-4z", "M9.5 10.5v3", "M14.5 10.5v3")
    val Machine = line("Machine", "M3.5 5.5h17v11h-17z", "M9 20h6", "M12 16.5V20")
    val Laptop = line("Laptop", "M5 5.5h14v9.5H5z", "M3 19h18")
    val Server = line("Server", "M4 4.5h16v6H4z", "M4 13.5h16v6H4z", "M7.5 7.5h.01", "M7.5 16.5h.01")
    val Phone = line("Phone", "M7.5 3h9a1.5 1.5 0 0 1 1.5 1.5v15a1.5 1.5 0 0 1-1.5 1.5h-9A1.5 1.5 0 0 1 6 19.5v-15A1.5 1.5 0 0 1 7.5 3z", "M11 18h2")
    val Settings = line(
        "Settings",
        "M12 9.2a2.8 2.8 0 1 1 0 5.6 2.8 2.8 0 0 1 0-5.6z",
        "M10.3 3.3h3.4l.5 2.4 1.6.9 2.3-.8 1.7 2.9-1.8 1.6v1.8l1.8 1.6-1.7 2.9-2.3-.8-1.6.9-.5 2.4h-3.4l-.5-2.4-1.6-.9-2.3.8-1.7-2.9 1.8-1.6v-1.8L4.2 8.7l1.7-2.9 2.3.8 1.6-.9z",
    )
    val Mail = line("Mail", "M4 6.5h16v11H4z", "M4.5 7.2l7.5 5.8 7.5-5.8")
    val Search = line("Search", "M11 4.5a6.5 6.5 0 1 1 0 13 6.5 6.5 0 0 1 0-13z", "M16 16l4 4")
    val Back = line("Back", "M15 5l-7 7 7 7", width = 1.8f)
    val ChevronRight = line("ChevronRight", "M9 6l6 6-6 6", width = 1.8f)
    val Next = line("Next", "M6 6l6 6-6 6", "M12 6l6 6-6 6", width = 1.8f)
    val ChevronDown = line("ChevronDown", "M6 9l6 6 6-6", width = 1.8f)
    val ChevronUp = line("ChevronUp", "M6 15l6-6 6 6", width = 1.8f)
    val More = solid(
        "More",
        "M5.5 10.5a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3z", "M12 10.5a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3z", "M18.5 10.5a1.5 1.5 0 1 1 0 3 1.5 1.5 0 0 1 0-3z",
    )
    val List = line("List", "M8 6.5h12", "M8 12h12", "M8 17.5h12", "M4 6.5h.01", "M4 12h.01", "M4 17.5h.01", width = 1.7f)
    val Plus = line("Plus", "M12 5v14", "M5 12h14", width = 1.8f)
    val Close = line("Close", "M6 6l12 12", "M18 6L6 18", width = 1.8f)
    val Edit = line("Edit", "M4 20h4L19 9l-4-4L4 16z", "M13.5 6.5l4 4")
    val Delete = line("Delete", "M4.5 7h15", "M9.5 7V4.5h5V7", "M6.5 7l1 12.5h9l1-12.5", "M10 11v5", "M14 11v5")
    val Refresh = line("Refresh", "M19.5 12a7.5 7.5 0 1 1-2.2-5.3", "M19.5 4.5v4h-4")
    val Warning = line("Warning", "M12 4l9 15.5H3z", "M12 10v4", "M12 17v.3")
    val Error = line("Error", "M12 3.5a8.5 8.5 0 1 1 0 17 8.5 8.5 0 0 1 0-17z", "M12 7.5V13", "M12 16.2v.3")
    val Question = line("Question", "M12 3.5a8.5 8.5 0 1 1 0 17 8.5 8.5 0 0 1 0-17z", "M9.6 9.6a2.5 2.5 0 1 1 3.4 2.3c-.6.3-1 .8-1 1.5v.6", "M12 16.8v.2")
    val Check = line("Check", "M5 12.5l4.5 4.5L19 7.5", width = 1.9f)
    val CheckCircle = line("CheckCircle", "M12 3a9 9 0 1 1 0 18 9 9 0 0 1 0-18z", "M8 12.5l2.8 2.8L16.5 9.5")
    val Bell = line("Bell", "M6 16v-5a6 6 0 0 1 12 0v5l1.5 2h-15z", "M10 20.5a2 2 0 0 0 4 0", width = 1.7f)
    val Bolt = line("Bolt", "M13 3L5 14h6l-1 7 8-11h-6z", width = 1.7f)
    val Terminal = line("Terminal", "M5.5 4.5h13a2.5 2.5 0 0 1 2.5 2.5v10a2.5 2.5 0 0 1-2.5 2.5h-13A2.5 2.5 0 0 1 3 17V7a2.5 2.5 0 0 1 2.5-2.5z", "M7 10l3 2.5L7 15", "M12.5 15H17")
    val File = line("File", "M6 3h8l4 4v14H6z", "M14 3v4h4")
    val Wrench = line("Wrench", "M14.5 6.5a4 4 0 0 0-5.2 5.2L4 17l3 3 5.3-5.3a4 4 0 0 0 5.2-5.2l-2.5 2.5-2.5-.5-.5-2.5z")
    val Folder = line("Folder", "M3.5 7a2 2 0 0 1 2-2h4l2 2h7a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-13a2 2 0 0 1-2-2z")
    val Chart = line("Chart", "M4 20h16", "M7 16.5v-5", "M12 16.5V6", "M17 16.5v-8")
    val Lock = line("Lock", "M6.5 10.5h11a1.5 1.5 0 0 1 1.5 1.5v7a1.5 1.5 0 0 1-1.5 1.5h-11A1.5 1.5 0 0 1 5 19v-7a1.5 1.5 0 0 1 1.5-1.5z", "M8.5 10.5V8a3.5 3.5 0 0 1 7 0v2.5")
    val Mic = line("Mic", "M12 3.5a3 3 0 0 1 3 3v5a3 3 0 0 1-6 0v-5a3 3 0 0 1 3-3z", "M5.5 11.5a6.5 6.5 0 0 0 13 0", "M12 18v2.5")
    val Send = line("Send", "M12 19V5", "M6 11l6-6 6 6", width = 1.9f)
    val Stop = solid("Stop", "M8.5 6h7A2.5 2.5 0 0 1 18 8.5v7a2.5 2.5 0 0 1-2.5 2.5h-7A2.5 2.5 0 0 1 6 15.5v-7A2.5 2.5 0 0 1 8.5 6z")
    val Chat = line("Chat", "M5 5h14a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2h-7l-4.5 3.5V17H5a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2z")
    val Copy = line("Copy", "M9 9h10v11H9z", "M15 9V5H5v11h4")
    // Work left running in the background (工单 #276): a clock; a turn the session began by itself as it ended: a circular arrow.
    val Clock = line("Clock", "M12 3a9 9 0 1 1 0 18 9 9 0 0 1 0-18z", "M12 7v5l3 2", width = 2f)
    val Woken = line("Woken", "M20 11a8 8 0 1 0-2.3 5.7", "M20 4v7h-7", width = 2f)
    val Link = line("Link", "M10 14a4 4 0 0 0 5.7 0l3-3a4 4 0 0 0-5.7-5.7l-1 1", "M14 10a4 4 0 0 0-5.7 0l-3 3a4 4 0 0 0 5.7 5.7l1-1")
    // A password shown or hidden (工单 #288): an eye, and the eye struck through.
    val Eye = line("Eye", "M2 12c2.5-4.5 6-7 10-7s7.5 2.5 10 7c-2.5 4.5-6 7-10 7s-7.5-2.5-10-7z", "M12 9.2a2.8 2.8 0 1 0 0 5.6 2.8 2.8 0 0 0 0-5.6z")
    val EyeOff = line("EyeOff", "M2 12c2.5-4.5 6-7 10-7s7.5 2.5 10 7c-2.5 4.5-6 7-10 7s-7.5-2.5-10-7z", "M12 9.2a2.8 2.8 0 1 0 0 5.6 2.8 2.8 0 0 0 0-5.6z", "M4 4l16 16")
}
