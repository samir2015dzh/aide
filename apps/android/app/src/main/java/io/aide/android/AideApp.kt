package io.aide.android

import android.app.Application
import io.aide.android.model.AppModel
import io.aide.android.ui.MotionSetting

/** Starts the owner role (the shared core, rust/crates/aide-mobile) with the app's process, as the iPhone app does on launch. */
class AideApp : Application() {
    lateinit var model: AppModel
        private set

    override fun onCreate() {
        super.onCreate()
        MotionSetting.load(this)
        model = AppModel(this)
        model.start()
    }
}
