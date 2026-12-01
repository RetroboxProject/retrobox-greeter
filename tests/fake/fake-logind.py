#!/usr/bin/env python3
"""A logind and a LightDM, just enough for retrobox-lock, on a private bus (see tests/lock-daemon.sh).

What retrobox-lock calls, and what comes back:
  login1.Manager      GetSessionByPID, ListInhibitors (the list is read from $FAKE_DIR/inhibitors.json
                      on every call), Inhibit (a pipe: it is "released" when the client closes it),
                      signal PrepareForSleep
  login1.Session      property Active, signal Lock
  DisplayManager.Session  Lock(): recorded; the session stops being active a moment later, as when
                      the greeter comes up
What the test says to it (org.test.Control on org.freedesktop.login1):
  PrepareForSleep(b), LogindLock(), SetActive(b)
Everything that happens is appended to $FAKE_DIR/log, one word per line.
"""
import json, os, sys
import dbus, dbus.service
from dbus.mainloop.glib import DBusGMainLoop
from gi.repository import GLib

DIR = os.environ["FAKE_DIR"]
SESSION = "/org/freedesktop/login1/session/_31"
DM_SESSION = os.environ.get("XDG_SESSION_PATH", "/org/freedesktop/DisplayManager/Session0")
state = {"active": True}


def log(word):
    with open(os.path.join(DIR, "log"), "a") as f:
        f.write(word + "\n")


class Manager(dbus.service.Object):
    @dbus.service.method("org.freedesktop.login1.Manager", in_signature="u", out_signature="o")
    def GetSessionByPID(self, pid):
        return dbus.ObjectPath(SESSION)

    @dbus.service.method("org.freedesktop.login1.Manager", in_signature="", out_signature="a(ssssuu)")
    def ListInhibitors(self):
        try:
            with open(os.path.join(DIR, "inhibitors.json")) as f:
                items = json.load(f)
        except FileNotFoundError:
            items = []
        log("list-inhibitors")
        return [(a, b, c, d, dbus.UInt32(e), dbus.UInt32(g)) for a, b, c, d, e, g in items]

    @dbus.service.method("org.freedesktop.login1.Manager", in_signature="ssss", out_signature="h")
    def Inhibit(self, what, who, why, mode):
        r, w = os.pipe()
        log("inhibit:%s:%s" % (what, mode))
        # the write end stays here; when the client closes the read end, a write fails
        GLib.timeout_add(100, self._watch, w)
        fd = dbus.types.UnixFd(r)  # dbus-python duplicates it: ours must go, or the client's close is never seen
        os.close(r)
        return fd

    def _watch(self, w):
        try:
            os.write(w, b"x")
        except OSError:
            log("inhibitor-released")
            return False
        return True

    @dbus.service.signal("org.freedesktop.login1.Manager", signature="b")
    def PrepareForSleep(self, going):
        pass


class Session(dbus.service.Object):
    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="ss", out_signature="v")
    def Get(self, iface, name):
        if name == "Active":
            return dbus.Boolean(state["active"])
        raise dbus.exceptions.DBusException("no such property " + name)

    @dbus.service.method(dbus.PROPERTIES_IFACE, in_signature="s", out_signature="a{sv}")
    def GetAll(self, iface):
        return {"Active": dbus.Boolean(state["active"])}

    @dbus.service.signal("org.freedesktop.login1.Session", signature="")
    def Lock(self):
        pass


class DmSession(dbus.service.Object):
    @dbus.service.method("org.freedesktop.DisplayManager.Session", in_signature="", out_signature="")
    def Lock(self):
        log("LOCK")
        GLib.timeout_add(300, self._greeter_up)  # the greeter comes up a moment later

    def _greeter_up(self):
        state["active"] = False
        return False


class Control(dbus.service.Object):
    def __init__(self, bus, path, manager, session):
        super().__init__(bus, path)
        self.manager, self.session = manager, session

    @dbus.service.method("org.test.Control", in_signature="b", out_signature="")
    def PrepareForSleep(self, going):
        log("sleep-signal:%s" % going)
        self.manager.PrepareForSleep(going)

    @dbus.service.method("org.test.Control", in_signature="", out_signature="")
    def LogindLock(self):
        log("logind-lock-signal")
        self.session.Lock()

    @dbus.service.method("org.test.Control", in_signature="b", out_signature="")
    def SetActive(self, active):
        state["active"] = bool(active)
        log("active:%s" % bool(active))


def main():
    DBusGMainLoop(set_as_default=True)
    bus = dbus.SystemBus()  # DBUS_SYSTEM_BUS_ADDRESS points at the private bus
    names = [dbus.service.BusName(n, bus) for n in ("org.freedesktop.login1", "org.freedesktop.DisplayManager")]
    manager = Manager(bus, "/org/freedesktop/login1")
    session = Session(bus, SESSION)
    DmSession(bus, DM_SESSION)
    Control(bus, "/org/test/Control", manager, session)
    open(os.path.join(DIR, "ready"), "w").close()
    GLib.MainLoop().run()


if __name__ == "__main__":
    sys.exit(main())
