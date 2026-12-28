// The phone core (rust/crates/aide-mobile) as the Android app calls it:
// the names gomobile gave cmd/aide-mobile/android (package aidecore, with
// -javapkg io.aide.android), so the app builds the same against this core
// or the Go one. The methods are libaidecore's (src/jvm.rs).
package io.aide.android.aidecore;

public abstract class Aidecore {
    static {
        System.loadLibrary("aidecore");
    }

    private Aidecore() {}

    /** Starts the owner role with its data in dataDir (once per process; later calls return the same port and token). */
    public static Info start(String dataDir) throws Exception {
        String s = start0(dataDir);
        int sp = s.indexOf(' ');
        return new Info(Long.parseLong(s.substring(0, sp)), s.substring(sp + 1));
    }

    private static native String start0(String dataDir) throws Exception;

    /** Keeps the relay connection up (the app came to the front). */
    public static native void resume();

    /** The loopback port serving LocalService now (it may change across pause and resume), or 0 before start. */
    public static native long port();

    /** Stops following the machines, keeping the relay connection to try again first (the app went to the background). */
    public static native void pause();

    /** Connects again over the network now in use. */
    public static native void networkChanged();

    /** Connects again when the device's addresses are not those last seen. */
    public static native void pathChanged();
}
