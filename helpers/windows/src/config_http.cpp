/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

#include "config_http.h"

#include <winsock2.h>
#include <ws2tcpip.h>

#include <chrono>
#include <condition_variable>
#include <cstring>
#include <memory>
#include <mutex>

namespace deskhop {

namespace {

/* One request, read off the socket. Returns false when the client went away
   before sending a whole one. */
bool read_request(SOCKET client, ApiRequest &request) {
    std::string raw;
    char buffer[2048];
    size_t header_end = std::string::npos;
    while (header_end == std::string::npos) {
        const int got = recv(client, buffer, sizeof buffer, 0);
        if (got <= 0) return false;
        raw.append(buffer, static_cast<size_t>(got));
        header_end = raw.find("\r\n\r\n");
        if (raw.size() > 64 * 1024) return false;
    }
    const size_t line_end = raw.find("\r\n");
    if (line_end == std::string::npos) return false;
    const std::string line = raw.substr(0, line_end);
    const size_t first_space = line.find(' ');
    const size_t second_space = line.find(' ', first_space == std::string::npos ? 0 : first_space + 1);
    if (first_space == std::string::npos || second_space == std::string::npos) return false;
    request.method = line.substr(0, first_space);
    request.target = line.substr(first_space + 1, second_space - first_space - 1);
    const size_t body_start = header_end + 4;
    request.body = raw.size() > body_start ? raw.substr(body_start) : "";
    return true;
}

/* The answer, or a promise of one: a request the board has to answer waits on
   this thread for the main loop, which is why it is a shared state and not a
   local. */
struct Pending {
    std::mutex mutex;
    std::condition_variable ready;
    std::string json;
    bool answered = false;
};

bool send_all(SOCKET client, const std::string &text) {
    size_t sent = 0;
    while (sent < text.size()) {
        const int wrote = send(client, text.data() + sent, static_cast<int>(text.size() - sent), 0);
        if (wrote <= 0) return false;
        sent += static_cast<size_t>(wrote);
    }
    return true;
}

std::string response(const char *status, const std::string &type, const std::string &body) {
    return std::string("HTTP/1.1 ") + status + "\r\nContent-Type: " + type +
           "\r\nContent-Length: " + std::to_string(body.size()) +
           "\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n" + body;
}

/* Monotonic milliseconds, for the idle clock: what the page asked and when. */
uint64_t monotonic_ms() {
    return static_cast<uint64_t>(
        std::chrono::duration_cast<std::chrono::milliseconds>(
            std::chrono::steady_clock::now().time_since_epoch())
            .count());
}

bool winsock_ready(std::function<void(const std::string &)> &log) {
    static std::once_flag once;
    static bool ok = false;
    std::call_once(once, [&log] {
        WSADATA data{};
        ok = WSAStartup(MAKEWORD(2, 2), &data) == 0;
        if (!ok) log("config page: WSAStartup failed (error " + std::to_string(WSAGetLastError()) + ")");
    });
    return ok;
}

} // namespace

ConfigHttp::ConfigHttp(std::string page, uint16_t wanted_port, Connected connected,
                       std::function<void(const std::string &)> log, Handler handler)
    : page_(std::move(page)), wanted_port_(wanted_port), connected_(std::move(connected)),
      log_(std::move(log)), handler_(std::move(handler)),
      listener_(static_cast<uintptr_t>(INVALID_SOCKET)) {}

ConfigHttp::~ConfigHttp() { stop(); }

bool ConfigHttp::start() {
    if (!winsock_ready(log_)) return false;

    for (const uint16_t wanted : {wanted_port_, static_cast<uint16_t>(0)}) {
        if (wanted == 0 && wanted_port_ != 0) continue;
        const SOCKET listener = socket(AF_INET, SOCK_STREAM, IPPROTO_TCP);
        if (listener == INVALID_SOCKET) continue;
        sockaddr_in address{};
        address.sin_family = AF_INET;
        address.sin_port = htons(wanted);
        inet_pton(AF_INET, "127.0.0.1", &address.sin_addr);
        if (bind(listener, reinterpret_cast<sockaddr *>(&address), sizeof address) != 0 ||
            listen(listener, 8) != 0) {
            closesocket(listener);
            continue;
        }
        sockaddr_in bound{};
        int length = sizeof bound;
        if (getsockname(listener, reinterpret_cast<sockaddr *>(&bound), &length) != 0) {
            closesocket(listener);
            continue;
        }
        listener_ = static_cast<uintptr_t>(listener);
        port_ = ntohs(bound.sin_port);
        /* The idle clock starts now: a socket no browser ever reaches goes away
           on its own instead of listening for the rest of the session. */
        last_request_ms_.store(monotonic_ms());
        close_asked_.store(false);
        running_ = true;
        thread_ = std::thread([this] { serve(); });
        log_("config page: http://127.0.0.1:" + std::to_string(port_) + "/");
        return true;
    }
    log_("config page: could not bind 127.0.0.1");
    return false;
}

void ConfigHttp::stop() {
    if (!running_.exchange(false)) return;
    const SOCKET listener = static_cast<SOCKET>(listener_);
    if (listener != INVALID_SOCKET) {
        /* Shutting it down is what wakes a thread blocked in accept(); closing
           it behind that would be a handle used after its lifetime. */
        shutdown(listener, SD_BOTH);
        closesocket(listener);
        listener_ = static_cast<uintptr_t>(INVALID_SOCKET);
    }
    if (thread_.joinable()) thread_.join();
}

bool ConfigHttp::idle_for(uint64_t milliseconds) const {
    const uint64_t last = last_request_ms_.load();
    if (last == 0) return false;
    return monotonic_ms() - last >= milliseconds;
}

void ConfigHttp::serve() {
    while (running_) {
        const SOCKET client = accept(static_cast<SOCKET>(listener_), nullptr, nullptr);
        if (client == INVALID_SOCKET) {
            if (!running_) break;
            continue;
        }
        answer_client(static_cast<uintptr_t>(client));
        closesocket(client);
    }
}

void ConfigHttp::answer_client(uintptr_t client_handle) {
    const SOCKET client = static_cast<SOCKET>(client_handle);
    ApiRequest request;
    if (!read_request(client, request)) return;
    last_request_ms_.store(monotonic_ms());

    ApiAction action = config_api_parse(request);
    if (action.kind == ApiAction::Kind::Close) {
        /* The page said it is gone. The answer is written before the socket goes
           down, which the main loop does on its next tick. */
        close_asked_.store(true);
        send_all(client, response("200 OK", "application/json", "{\"status\":0}"));
        return;
    }
    if (action.kind == ApiAction::Kind::Page) {
        send_all(client, response("200 OK", "text/html; charset=utf-8", page_));
        return;
    }
    /* The one question the helper answers itself, and the one the page asks
       before it asks for a field. Handed to the handler it was a field request
       with no id — a refusal, which the page read as "not connected" and never
       retried. It was exactly that on both branches. */
    if (action.kind == ApiAction::Kind::State) {
        send_all(client, response("200 OK", "application/json", config_api_state(connected_())));
        return;
    }
    if (action.kind == ApiAction::Kind::NotFound) {
        send_all(client, response("404 Not Found", "text/plain", "no such path"));
        return;
    }
    if (action.kind == ApiAction::Kind::BadRequest) {
        log_("config page: refused a request: " + action.detail);
        send_all(client, response("400 Bad Request", "application/json",
                                  config_api_refusal(action.detail)));
        return;
    }

    auto pending = std::make_shared<Pending>();

    handler_(request, [pending](std::string answer) {
        std::lock_guard<std::mutex> lock(pending->mutex);
        if (pending->answered) return;
        pending->json = std::move(answer);
        pending->answered = true;
        pending->ready.notify_all();
    });

    std::unique_lock<std::mutex> lock(pending->mutex);
    if (!pending->ready.wait_for(lock, std::chrono::seconds(2), [&] { return pending->answered; })) {
        log_("config page: no answer from the board in 2 s");
        lock.unlock();
        send_all(client, response("504 Gateway Timeout", "application/json",
                                  config_api_refusal("no answer from the board")));
        return;
    }
    const std::string answer = pending->json;
    lock.unlock();
    send_all(client, response("200 OK", "application/json", answer));
}

} // namespace deskhop
