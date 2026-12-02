package machine

import (
	"bytes"
	"crypto/aes"
	"crypto/cipher"
	"crypto/rand"
	"encoding/hex"
	"errors"
	"fmt"
	"os/exec"
	"strings"
	"sync"
)

// On a Mac a custom agent's secrets are sealed with a key kept in the
// owner's login keychain (工单 #232 裁定第 11 条 (a)): the file beside the
// machine's keys holds only ciphertext, which opens nowhere without this
// user's keychain. aided runs as the owner's LaunchAgent, in their session,
// where the login keychain is unlocked. It is built without cgo, so the
// keychain is reached through /usr/bin/security; the key goes in on its
// standard input (security -i), never in a process's arguments, which other
// users can read. The item is the security tool's, so reading it back asks
// nothing.

// keychainService and keychainAccount name the item (a test's own in tests).
var (
	keychainService = "com.aide.app.agent-secrets"
	keychainAccount = "aided"
)

// sealedPrefix marks a value sealed here; one without it is from before (kept
// as it was, in the keys folder) and is read as it is, then sealed when next
// written.
const sealedPrefix = "aidekc1:"

const secretStore = "the macOS login keychain (item com.aide.app.agent-secrets)"

var secretKey struct {
	sync.Mutex
	key []byte
}

// keychainKey is the sealing key, from the keychain. When create is true, it is
// made and stored there the first time; openSecret passes false so decrypting
// existing ciphertext never creates a brand-new key.
func keychainKey(create bool) ([]byte, error) {
	secretKey.Lock()
	defer secretKey.Unlock()
	if secretKey.key != nil {
		return secretKey.key, nil
	}
	readKey := func() ([]byte, error, bool) {
		out, err := exec.Command("/usr/bin/security", "find-generic-password", "-s", keychainService, "-a", keychainAccount, "-w").Output()
		if err == nil {
			k, derr := hex.DecodeString(strings.TrimSpace(string(out)))
			if derr != nil || len(k) != 32 {
				return nil, errors.New("the keychain item " + keychainService + " is not a key Aide made"), false
			}
			return k, nil, false
		}
		var ee *exec.ExitError
		if errors.As(err, &ee) && ee.ExitCode() == 44 { // 44: no such item
			return nil, nil, true
		}
		return nil, fmt.Errorf("reading the keychain: %w", err), false
	}
	k, err, missing := readKey()
	if err != nil {
		return nil, err
	}
	if !missing {
		secretKey.key = k
		return k, nil
	}
	if !create {
		return nil, errors.New("the keychain item " + keychainService + " is missing")
	}
	k = make([]byte, 32)
	if _, err := rand.Read(k); err != nil {
		return nil, err
	}
	cmd := exec.Command("/usr/bin/security", "-i")
	// Omit -U so two concurrent processes racing on first creation cannot
	// overwrite each other's key; if the other won, re-read its item below.
	cmd.Stdin = strings.NewReader(fmt.Sprintf("add-generic-password -s %s -a %s -l \"Aide agent secrets\" -w %s\n", keychainService, keychainAccount, hex.EncodeToString(k)))
	var stderr bytes.Buffer
	cmd.Stderr = &stderr
	runErr := cmd.Run()
	if errText := strings.TrimSpace(stderr.String()); runErr != nil || errText != "" {
		if existing, rerr, stillMissing := readKey(); rerr == nil && !stillMissing {
			secretKey.key = existing
			return existing, nil
		}
		return nil, fmt.Errorf("keeping the key in the keychain: %v %s", runErr, errText)
	}
	secretKey.key = k
	return k, nil
}

// sealSecret seals a custom agent's secret with the keychain's key (AES-GCM).
func sealSecret(b []byte) ([]byte, error) {
	k, err := keychainKey(true)
	if err != nil {
		return nil, err
	}
	gcm, err := newGCM(k)
	if err != nil {
		return nil, err
	}
	nonce := make([]byte, gcm.NonceSize())
	if _, err := rand.Read(nonce); err != nil {
		return nil, err
	}
	return append([]byte(sealedPrefix), gcm.Seal(nonce, nonce, b, []byte(sealedPrefix))...), nil
}

// openSecret opens what sealSecret sealed; a value from before, kept as it
// was, as it is.
func openSecret(b []byte) ([]byte, error) {
	rest, ok := bytes.CutPrefix(b, []byte(sealedPrefix))
	if !ok {
		return b, nil
	}
	k, err := keychainKey(false)
	if err != nil {
		return nil, err
	}
	gcm, err := newGCM(k)
	if err != nil {
		return nil, err
	}
	if len(rest) < gcm.NonceSize() {
		return nil, errors.New("a sealed secret too short")
	}
	return gcm.Open(nil, rest[:gcm.NonceSize()], rest[gcm.NonceSize():], []byte(sealedPrefix))
}

func newGCM(k []byte) (cipher.AEAD, error) {
	c, err := aes.NewCipher(k)
	if err != nil {
		return nil, err
	}
	return cipher.NewGCM(c)
}
