import { ReactNode, useCallback, useEffect, useState } from "react";
import { api, LOCKED_EVENT } from "../api";

type State = "loading" | "setup" | "login" | "open" | "offline";

/**
 * Password gate in front of the whole app. The first visit sets a password; afterwards
 * each browser session unlocks with it. Children mount only while unlocked, so no data
 * request or event stream runs while locked.
 */
export function AuthGate({ children }: { children: ReactNode }) {
  const [state, setState] = useState<State>("loading");

  const check = useCallback(() => {
    api.auth
      .status()
      .then((s) => setState(!s.configured ? "setup" : s.authenticated ? "open" : "login"))
      .catch(() => setState("offline"));
  }, []);

  useEffect(() => {
    check();
    const onLocked = () => check();
    window.addEventListener(LOCKED_EVENT, onLocked);
    return () => window.removeEventListener(LOCKED_EVENT, onLocked);
  }, [check]);

  if (state === "open") return <>{children}</>;
  return (
    <div className="app">
      <div className="modal-backdrop">
        {state === "loading" ? null : state === "offline" ? (
          <div className="modal auth" role="dialog" aria-label="Server unreachable">
            <div className="modal-head">
              <h2>Private Explorer</h2>
            </div>
            <p className="muted">The server is not reachable.</p>
            <button className="btn primary" onClick={check}>Retry</button>
          </div>
        ) : (
          <PasswordForm setup={state === "setup"} onDone={() => setState("open")} onConflict={check} />
        )}
      </div>
    </div>
  );
}

function PasswordForm({ setup, onDone, onConflict }: { setup: boolean; onDone(): void; onConflict(): void }) {
  const [pw, setPw] = useState("");
  const [confirm, setConfirm] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);

  const submit = async () => {
    if (setup) {
      if (pw.length < 4) return setError("Use at least 4 characters.");
      if (pw !== confirm) return setError("The passwords do not match.");
    }
    setBusy(true);
    setError(null);
    try {
      await (setup ? api.auth.setup(pw) : api.auth.login(pw));
      onDone();
    } catch (e) {
      const status = (e as { status?: number }).status;
      if (status === 409) {
        // Another tab already set (or reset) the password: re-check the mode.
        onConflict();
        return;
      }
      setError(status === 401 ? "Wrong password." : (e as Error).message);
      setPw("");
    } finally {
      setBusy(false);
    }
  };

  return (
    <form
      className="modal auth"
      role="dialog"
      aria-label={setup ? "Set a password" : "Unlock"}
      onSubmit={(e) => {
        e.preventDefault();
        submit();
      }}
    >
      <div className="modal-head">
        <h2>{setup ? "Set a password" : "Unlock Private Explorer"}</h2>
      </div>
      <p className="muted small">
        {setup
          ? "Choose the password that unlocks this app. You will be asked for it in every new browser session."
          : "Enter your password to continue."}
      </p>
      <input
        type="password"
        value={pw}
        onChange={(e) => setPw(e.target.value)}
        placeholder="Password"
        autoComplete={setup ? "new-password" : "current-password"}
        autoFocus
      />
      {setup && (
        <input
          type="password"
          value={confirm}
          onChange={(e) => setConfirm(e.target.value)}
          placeholder="Confirm password"
          autoComplete="new-password"
        />
      )}
      {error && <div className="error">{error}</div>}
      <button className="btn primary" disabled={busy || !pw}>
        {setup ? "Set password" : "Unlock"}
      </button>
    </form>
  );
}
