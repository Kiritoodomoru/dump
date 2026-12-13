package app.dump.terminal

import android.app.Application

class DumpApplication : Application() {
  override fun onCreate() {
    super.onCreate()
    try {
      CrashReporter.install(this)
      CrashReporter.flushPendingAsync(this)
    } catch (_: Throwable) {
    }
  }
}
