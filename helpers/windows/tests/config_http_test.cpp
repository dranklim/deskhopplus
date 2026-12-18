/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * The helper's own HTTP surface, over a real loopback socket: what the config
 * page is answered, and which requests never reach the board.
 *
 * The page asks one question before it asks for anything else — /api/state,
 * whether the helper has its board. Answered through the board's own path that
 * question was a field request with no field id: a refusal, which the page read
 * as "not connected" and never retried, so its Connect button did nothing.
 */

#include <winsock2.h>
#include <ws2tcpip.h>

#include <cstdio>
#include <string>

#include "config_api.h"
#include "config_http.h"

static int failures = 0;

#define CHECK(cond, what)                                                    \
    do {                                                                     \
        if (!(cond)) {                                                       \
            ++failures;                                                      \
            std::printf("FAIL %s:%d %s\n", __FILE__, __LINE__, (what));      \
        }                                                                    \
    } while (0)

/* One request, the way a browser makes it, and the whole answer back. */
static std::string ask(uint16_t port, const std::string &method, const std::string &target) {
    const SOCKET sock = socket(AF_INET, SOCK_STREAM, 0);
    if (sock == INVALID_SOCKET) return "";
    const DWORD timeout = 5000;
    setsockopt(sock, SOL_SOCKET, SO_RCVTIMEO, reinterpret_cast<const char *>(&timeout),
               sizeof timeout);
    sockaddr_in address{};
    address.sin_family = AF_INET;
    address.sin_port = htons(port);
    inet_pton(AF_INET, "127.0.0.1", &address.sin_addr);
    if (connect(sock, reinterpret_cast<sockaddr *>(&address), sizeof address) != 0) {
        closesocket(sock);
        return "";
    }
    const std::string request = method + " " + target + " HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
    if (send(sock, request.data(), static_cast<int>(request.size()), 0) <= 0) {
        closesocket(sock);
        return "";
    }
    std::string raw;
    char buffer[4096];
    for (;;) {
        const int got = recv(sock, buffer, sizeof buffer, 0);
        if (got <= 0) break;
        raw.append(buffer, static_cast<size_t>(got));
    }
    closesocket(sock);
    return raw;
}

/* The status class and the body of a response, split where HTTP splits them. */
static std::string status_of(const std::string &raw) { return raw.substr(0, raw.find("\r\n")); }

static std::string body_of(const std::string &raw) {
    const size_t at = raw.find("\r\n\r\n");
    return at == std::string::npos ? "" : raw.substr(at + 4);
}

int main() {
    WSADATA data{};
    if (WSAStartup(MAKEWORD(2, 2), &data) != 0) {
        std::printf("FAIL winsock did not start\n");
        return 1;
    }

    /* Whether the helper has its board, the one thing this test moves; and an
       answer the handler gives, to show a field request does reach it. */
    bool connected = true;
    int handed = 0;
    const std::string board_answer = deskhop::config_api_answer(DH_CFG_OK, {1, 2, 3});

    deskhop::ConfigHttp http("<html>the config page</html>", 0, [&] { return connected; },
                             [](const std::string &) {},
                             [&](const deskhop::ApiRequest &, deskhop::ConfigHttp::Reply reply) {
                                 ++handed;
                                 reply(board_answer);
                             });
    if (!http.start()) {
        std::printf("FAIL the loopback listener did not start\n");
        return 1;
    }
    const uint16_t port = http.port();

    /* The idle clock starts with the socket, so a server no browser ever reaches
       does not sit listening for the rest of the session. */
    CHECK(http.idle_for(0), "the idle clock does not start with the socket");

    std::string answer = ask(port, "GET", "/api/state");
    CHECK(status_of(answer).find("200 OK") != std::string::npos, "the state is not answered 200");
    CHECK(body_of(answer) == "{\"connected\":1}",
          "with a board the page is told connected:1 — a refusal here is a page that "
          "says 'not connected' for ever and a Connect button that does nothing");
    CHECK(handed == 0, "and the question did not go to the board's own request path");

    connected = false;
    answer = ask(port, "GET", "/api/state");
    CHECK(body_of(answer) == "{\"connected\":0}", "without one it is told connected:0");

    answer = ask(port, "GET", "/");
    CHECK(status_of(answer).find("200 OK") != std::string::npos, "the page is not served");
    CHECK(body_of(answer) == "<html>the config page</html>", "and it is not the page it was given");

    answer = ask(port, "POST", "/api/field?id=77&value=1,2");
    CHECK(handed == 1, "a field request does not reach the board's path");
    CHECK(status_of(answer).find("200 OK") != std::string::npos &&
              body_of(answer) == board_answer,
          "and the board's answer does not come back to the page as it was given");

    /* A service button: one request like a field, and it reaches the board's
       path too — the service frame is the board's to answer, not the helper's. */
    answer = ask(port, "POST", "/api/service?cmd=1");
    CHECK(handed == 2, "a service request does not reach the board's path");
    CHECK(status_of(answer).find("200 OK") != std::string::npos &&
              body_of(answer) == board_answer,
          "and the board's answer to a service does not come back to the page");

    answer = ask(port, "POST", "/api/service");
    CHECK(status_of(answer).find("400") != std::string::npos,
          "a service request with no command is not a 400");
    CHECK(handed == 2, "and it never reached the board");

    answer = ask(port, "GET", "/api/nothing");
    CHECK(status_of(answer).find("404") != std::string::npos, "an unknown path is not a 404");

    answer = ask(port, "POST", "/api/field");
    CHECK(status_of(answer).find("400") != std::string::npos, "a field request with no id is not a 400");
    CHECK(handed == 2, "and it never reached the board");

    /* The page is served only while it is being used: a tab that has just been
       talking is not idle, and its goodbye is what asks for the socket to go. */
    CHECK(!http.close_asked(), "the socket was to be put away before the page said goodbye");
    CHECK(!http.idle_for(30000), "a page that was just answered counts as idle");
    answer = ask(port, "POST", "/api/close");
    CHECK(status_of(answer).find("200 OK") != std::string::npos, "the goodbye is not answered");
    CHECK(http.close_asked(), "the goodbye did not ask for the socket to be put away");
    CHECK(handed == 2, "and the goodbye never reached the board");
    CHECK(http.idle_for(0), "a page that was just answered counts as idle");

    http.stop();
    WSACleanup();

    if (failures == 0)
        std::printf("config_http_test: the page is served, /api/state is answered by the helper "
                    "itself with what the session can do, and a field request goes to the board\n");
    return failures == 0 ? 0 : 1;
}
