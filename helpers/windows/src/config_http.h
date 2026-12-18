/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#pragma once
/*
 * The helper's own copy of the config page, on 127.0.0.1.
 *
 * Why this exists at all: the config page has always come off the config drive,
 * and the board only answers the page in config mode — the chord, a reboot, a
 * mounted volume, and a Chromium browser for WebHID. The page itself is the same
 * page (webconfig: helper_transport.js swaps WebHID for these HTTP requests),
 * and the requests are carried to the board as CFG_* frames on the session the
 * helper already has.
 *
 * Bound to the loopback address only: nothing off this computer can read or
 * write the config through it, and there is no authentication to get wrong.
 *
 * The socket lives on its own thread; a request that needs the board is handed
 * to the main loop (which owns the session) and its answer comes back to this
 * thread. Nothing here touches the session.
 */

#include <atomic>
#include <cstdint>
#include <functional>
#include <string>
#include <thread>

#include "config_api.h"

namespace deskhop {

class ConfigHttp {
  public:
    /* Answers one request: fill in the JSON text, from any thread, once. */
    using Reply = std::function<void(std::string)>;
    using Handler = std::function<void(const ApiRequest &, Reply)>;

    /* Whether the helper has its board, for /api/state. Called from the HTTP
       thread, so it must read something the main loop publishes rather than
       the session itself. */
    using Connected = std::function<bool()>;

    /* `wanted_port` is tried first; 0 or a taken port binds an ephemeral one.
       The port actually bound is `port()` once start() has returned true. */
    ConfigHttp(std::string page, uint16_t wanted_port, Connected connected,
               std::function<void(const std::string &)> log, Handler handler);
    ~ConfigHttp();

    bool start();
    void stop();
    uint16_t port() const { return port_; }

    /* The helper serves the page only while it is being used: these two are how
       the main loop knows to put the socket away. `idle_for` is measured from
       the last request (or from the moment the socket was opened, so a server
       no browser ever reached does not sit there either). Both are written on
       the HTTP thread and read on the main loop. */
    bool idle_for(uint64_t milliseconds) const;
    bool close_asked() const { return close_asked_.load(); }

  private:
    void serve();
    void answer_client(uintptr_t client);
    std::string exchange(const std::string &raw, std::string &status);

    std::string page_;
    uint16_t wanted_port_;
    Connected connected_;
    std::function<void(const std::string &)> log_;
    Handler handler_;

    uintptr_t listener_;
    uint16_t port_ = 0;
    std::atomic<bool> running_{false};
    std::atomic<uint64_t> last_request_ms_{0};
    std::atomic<bool> close_asked_{false};
    std::thread thread_;
};

} // namespace deskhop
