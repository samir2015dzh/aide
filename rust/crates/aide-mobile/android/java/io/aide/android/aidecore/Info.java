// Where the phone core serves LocalService: 127.0.0.1:port, to callers that
// send "Authorization: Bearer <token>" (gomobile's aidecore.Info).
package io.aide.android.aidecore;

public final class Info {
    private long port;
    private String token;

    public Info() {
        this(0, "");
    }

    public Info(long port, String token) {
        this.port = port;
        this.token = token;
    }

    public long getPort() {
        return port;
    }

    public void setPort(long v) {
        port = v;
    }

    public String getToken() {
        return token;
    }

    public void setToken(String v) {
        token = v;
    }

    @Override
    public String toString() {
        return "Info{Port:" + port + "}"; // not the token
    }
}
