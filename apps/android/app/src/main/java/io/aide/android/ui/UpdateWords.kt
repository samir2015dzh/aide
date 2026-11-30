package io.aide.android.ui

import io.aide.android.model.AppUpdate
import io.aide.android.model.UpdateFailure
import java.util.Locale

/** What Settings › This phone says of the app's updates (工单 #192); "" when there is nothing to say. */
fun updateLine(u: AppUpdate): String = when (u) {
    AppUpdate.Off -> t("A development build: it doesn't check for updates.", "开发版：不检查更新。")
    AppUpdate.Idle -> ""
    AppUpdate.Checking -> t("Checking for updates…", "正在检查更新…")
    AppUpdate.Current -> t("Up to date.", "已是最新版本。")
    is AppUpdate.Available -> t(
        "Version ${u.release.version} is out (${megabytes(u.release.size)}).",
        "新版本 ${u.release.version} 已发布（${megabytes(u.release.size)}）。",
    )
    is AppUpdate.Downloading -> t(
        "Downloading ${u.release.version}… ${u.done * 100 / u.release.size}%",
        "正在下载 ${u.release.version}… ${u.done * 100 / u.release.size}%",
    )
    is AppUpdate.Ready -> t(
        "${u.release.version} is downloaded and checked. Android asks you to confirm the install.",
        "${u.release.version} 已下载并校验。安装时 Android 会请你确认。",
    )
    is AppUpdate.Installing -> t(
        "Confirm the install in Android’s installer: it replaces this version with ${u.release.version}.",
        "请在 Android 的安装界面确认：它会把当前版本替换为 ${u.release.version}。",
    )
    is AppUpdate.Failed -> updateFailureText(u.reason)
}

/** Why an update failed, in the owner's words; the detail (a server's or the system's message) goes under it. */
fun updateFailureText(r: UpdateFailure): String = when (r) {
    UpdateFailure.Network -> t("Couldn’t reach GitHub: check the network and try again.", "连不上 GitHub：请检查网络后重试。")
    UpdateFailure.NoFeed -> t("The latest release has no update for Android.", "最新发布里没有 Android 的更新。")
    UpdateFailure.Unsigned -> t(
        "The update information isn’t signed with Aide’s release key, so it was ignored.",
        "更新信息没有 Aide 发布密钥的签名，已忽略。",
    )
    UpdateFailure.BadFeed -> t("The update information can’t be read.", "无法读取更新信息。")
    UpdateFailure.Mismatch -> t(
        "The download isn’t the release’s APK (its size or SHA-256 differs), so it was deleted.",
        "下载的文件与发布的 APK 不符（大小或 SHA-256 不同），已删除。",
    )
    UpdateFailure.Install -> t("Android’s installer didn’t install it.", "Android 的安装程序没有完成安装。")
}

private fun megabytes(bytes: Long): String = String.format(Locale.ROOT, "%.1f MB", bytes / 1_048_576.0)
