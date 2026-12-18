/* SPDX-License-Identifier: GPL-3.0-only */
/* Copyright (c) 2026 Derek Reynolds */

/*
 * The Windows helper: a single portable exe that finds the device, seizes
 * every channel, introduces itself, keeps the session alive (#49), and carries
 * the clipboard across it (#52).
 *
 * Clipboard text, images and files (#52, #55, #56); cursor placement is #53. Nothing needs installing: see helpers/windows/README.md
 * and ADR-0006.
 *
 * ---------------------------------------------------------------------------
 * THE LOOP, AND WHY IT IS ONE THREAD
 *
 * Device events arrive as WM_DEVICECHANGE on this window. Reports arrive as
 * overlapped read completions. MsgWaitForMultipleObjectsEx waits on both at
 * once, so they are handled in arrival order on the thread that owns the
 * window — the same thread the tray and (later) clipboard ownership must run
 * on anyway. The shared core assumes a single-threaded caller. There is
 * nothing here to lock, and that is a decision rather than an accident.
 *
 * Nothing in this file decides anything about the session. Every decision is
 * src/core/dh_helper.c, reached through HelperSession. This file carries
 * messages and owns the clock. What each output *means* is output_dispatch.cpp,
 * so that every arm of it is reachable by a test (#152); this file is the Win32
 * half of that seam.
 * ---------------------------------------------------------------------------
 */

#include <windows.h>

#include <commdlg.h>
#include <dbt.h>
#include <shellapi.h>
#include <shlobj.h>

#include <share.h>
#include <algorithm>
#include <cstdio>
#include <cstdlib>
#include <deque>
#include <filesystem>
#include <functional>
#include <map>
#include <memory>
#include <mutex>
#include <string>
#include <utility>
#include <vector>

#include "autostart.h"
#include "channel_identity.h"
#include "clip_service.h"
#include "clipboard.h"
#include "config_api.h"
#include "config_http.h"
#include "config_service.h"
#include "cursor_placement.h"
#include "debug_logging.h"
#include "dh_p256.h"
#include "file_store.h"
#include "fw_image.h"
#include "helper_session.h"
#include "hid_transport.h"
#include "host_sleep.h"
#include "output_dispatch.h"
#include "seal_aead.h"
#include "secret_store.h"
#include "tray.h"

/* The config page the helper serves on 127.0.0.1 (tools/gen-helper-page-inc.py,
   from webconfig/render.py's helper output). */
#include "config_page.inc"

namespace deskhop {

namespace {

constexpr wchar_t kWindowClass[] = L"deskhopplus_helper";
/* One instance per user session. Two helpers would both try to seize the same
   channel and the second would sit in "every channel refused" for ever, which
   is a true report of a self-inflicted problem and a confusing one — the
   likeliest way to reach it is autostart having already started one. */
constexpr wchar_t kInstanceMutex[] = L"Local\\deskhopplus-helper";

/* Fine enough that a heartbeat is never late by much, and the same figure the
   macOS helper ticks at. ADR-0004's interval is a second; a quarter of it
   leaves room for the wait to be woken by something else first. */
constexpr uint32_t kTickMs = 250;
/* One step of the Windows clock. The beat timer and GetTickCount64 both move
   in steps of about 15.6 ms, so a beat can read as a step short of kTickMs;
   without the slack the tick would skip it and run at half rate inside a
   modal loop (#262). */
constexpr uint32_t kTickSlackMs = 16;
/* The timer that keeps the beat alive inside a modal message loop; see
   WM_TIMER in Helper::handle (#161). */
constexpr UINT_PTR kBeatTimerId = 1;
/* The config page's own message: the HTTP thread hands a request over and
   waits for the main loop, which is where the session lives. */
constexpr UINT kConfigJobsMessage = WM_APP + 3;
/* Tried first; a taken port falls back to whatever the system gives, and the
   URL is logged either way. */
constexpr uint16_t kConfigPort = 47821;
/* How long the page may be quiet before the socket goes away again. The page
   itself asks for a state every five seconds while its tab is open, and says
   goodbye when it closes, so this is only reached by a browser that never
   arrived or one that died without a word. Two minutes, not thirty seconds:
   a background tab has its timers clamped to once a minute. */
constexpr uint64_t kConfigIdleMs = 120000;

/* How often to re-sweep while no channel has been found (#157). Long enough
   that an absent device costs one SetupAPI enumeration a second and nothing
   else — the sweep logs only when its answer changes — and short enough that
   a sweep taken a few milliseconds into a reboot's device rebuild is
   corrected before the user reaches for the tray. Nothing sweeps once a
   channel is found. */
constexpr uint32_t kRescanMs = 1000;

std::string hex(const std::vector<uint8_t> &bytes) {
    std::string out;
    char pair[3];
    for (uint8_t byte : bytes) {
        std::snprintf(pair, sizeof pair, "%02x", byte);
        out += pair;
    }
    return out;
}

} // namespace

/*
 * The shim. What each output *means* is output_dispatch.cpp's, which is where
 * a test can watch it (#152); this class is the Win32 half of that seam — the
 * tray, the transport, this computer's clipboard, the secret store and the
 * clock — plus the run loop that carries messages between them.
 */
class Helper : public HelperEffects {
  public:
    bool start(HINSTANCE instance);
    int run();
    void stop() { PostQuitMessage(0); }

    /* HelperEffects: one line each over the real object. Public because the
       interface is, and for no other reason — nothing calls them but the
       dispatch. */
    bool store_board_key(const std::vector<uint8_t> &key) override {
        return secrets_.save_board_key(key);
    }
    void acquire_channels() override { transport_.acquire(); }
    void release_channels() override { transport_.release(); }
    bool send(const std::vector<uint8_t> &frame) override {
        return transport_.send(frame.data(), frame.size(),
                               session_->have_negotiated() ? session_->negotiated().channel_count : 1);
    }
    bool build_frame(uint8_t type, const std::vector<uint8_t> &body,
                     std::vector<uint8_t> &out) override {
        return session_->emit(type, body, out);
    }
    void note_sent() override { session_->note_sent(now_ms()); }
    void note_send_refused() override { session_->note_send_refused(); }
    void show_state(dh_helper_state state) override {
        tray_.show(words::presence_state(state, transport_.mode() == Mode::Config,
                                         session_->can_send_bulk()));
    }
    void deliver_text(const std::vector<uint8_t> &utf8) override {
        clipboard_.deliver_text(utf8);
    }
    void deliver_bundle(const std::vector<uint8_t> &utf8,
                        const std::vector<uint8_t> &png) override {
        clipboard_.deliver_bundle(utf8, png);
    }
    void deliver_image(const std::vector<uint8_t> &png) override {
        if (prefetched_image_id_ != 0) {
            prefetched_image_id_ = 0;
            clipboard_.deliver_image(png, prefetched_image_sequence_);
            return;
        }
        clipboard_.deliver_image(png);
    }
    void lazy_image(uint32_t id, uint64_t total) override {
        prefetched_image_id_ = id;
        prefetched_image_sequence_ = GetClipboardSequenceNumber();
        log("prefetching remote image " + std::to_string(id) + " of " +
            std::to_string(total) + " bytes without claiming the Windows clipboard");
        dispatch_.emit(clipboard_service_->request_lazy_image(id));
    }
    void cancel_lazy_image(uint32_t id) override {
        if (prefetched_image_id_ == id) prefetched_image_id_ = 0;
    }
    void schedule_retry(uint32_t after_ms) override {
        /* Compared as an unsigned difference in run(), never as `now >= then`:
           the clock is 32-bit milliseconds and wraps, and a plain comparison
           would fire every retry at once for the 24 days after it does. */
        retry_pending_ = true;
        retry_at_ = now_ms() + after_ms;
    }
    void ask_about_files(const deskhop::FileOffer &offer) override {
        log(std::to_string(offer.files.size()) + " file(s), " + std::to_string(offer.total) +
            " bytes, offered from the other computer; waiting for an answer here before "
            "anything crosses");
        tray_.ask_about_files(offer);
    }

    /* A balloon, which is where the user already looks for anything the
       clipboard has to say. It names a remedy, which is the bar tray.h sets
       for interrupting anyone. */
    void tell_user(const std::string &message) override {
        log(message);
        tray_.balloon(message);
    }
    void tell_news(const std::string &message) override {
        log(message);
        tray_.balloon(message, false);
    }
    void show_peer(bool connected) override { tray_.show_peer(connected); }
    void withdraw_file_question(uint32_t id) override { tray_.withdraw_file_question(id); }
    /* Written first, then referenced. The order is the guarantee: a reference
       only ever points at a set that is complete on disk, so a failed write
       leaves the clipboard alone rather than pointing at half a file. */
    void deliver_files(const FileDelivery &delivery) override {
        FileStore::Written written;
        if (!files_.write(delivery, written)) {
            log(std::to_string(delivery.files.size()) +
                " file(s) arrived and could not be written; nothing was put on the clipboard");
            return;
        }
        clipboard_.deliver_files(written.paths);
    }
    std::vector<ClipOutput> clip_policy_changed(uint8_t flags, uint8_t cap_mb) override {
        std::vector<ClipOutput> outputs = clipboard_service_->policy_changed(flags);
        for (ClipOutput &item : clipboard_service_->capacity_changed(cap_mb))
            outputs.push_back(std::move(item));
        return outputs;
    }
    void log(const std::string &message) override;

  private:
    static LRESULT CALLBACK window_proc(HWND window, UINT message, WPARAM w, LPARAM l);
    LRESULT handle(UINT message, WPARAM w, LPARAM l);

    void feed(const std::vector<Output> &outputs);
    /* Tell the board this PC sleeps (1) or is awake (0) (#293). */
    void send_host_sleep(uint8_t asleep);
    /* The config page on 127.0.0.1: start it, and answer what it asks. */
    void start_config_page();
    void open_config_page();
    /*
     * Updating the firmware over the same session (docs/protocol.md 0x1C):
     * pick a .uf2, hand the board its image a few pages at a time, and let the
     * board's own ACK say where it has got to. No bootloader, no drive, no
     * config mode — the board writes the image it is running and restarts into
     * it, and the peer board copies it over the inter-board link as it always
     * does when the two disagree.
     */
    void start_firmware_update();
    void send_firmware_pages();
    void firmware_push_failed(const std::string &why);
    void on_firmware_answer(uint32_t cookie, const ConfigService::Answer &answer);
    void drain_config_jobs();
    void begin_config_request(const ApiRequest &request, ConfigHttp::Reply reply);
    void tick(uint32_t now, bool nested);
    void abandon_prefetched_image();

    /*
     * Monotonic, deliberately. A wall clock going backwards — routine on a
     * laptop coming out of sleep — would stall the heartbeat past the device's
     * absence deadline and kill a healthy session. The core compares its
     * milliseconds as unsigned differences, so truncating to 32 bits here is
     * arithmetic rather than a session dropped every 49 days.
     */
    uint32_t now_ms() const { return static_cast<uint32_t>(GetTickCount64()); }

    Tray::Callbacks tray_callbacks();
    std::wstring log_path() const { return secrets_.directory() + L"\\helper.log"; }
    void open_log(const wchar_t *mode);
    void set_debug_logging(bool on);

    static Helper *instance_;

    HWND window_{nullptr};
    UINT taskbar_created_{0};
    HANDLE single_instance_{nullptr};
    /* Off by default (#271): off writes nothing and leaves helper.log alone. */
    bool debug_logging_{false};
    FILE *log_file_{nullptr};

    SecretStore secrets_;
    std::unique_ptr<HelperSession> session_;
    std::unique_ptr<Autostart> autostart_;
    std::unique_ptr<ClipService> clipboard_service_;
    std::unique_ptr<CursorPlacement> cursor_placement_;
    /* One config field per frame on the session the helper already has, and
       the page that asks over 127.0.0.1 (docs/protocol.md 0x12-0x19). */
    std::unique_ptr<ConfigService> config_service_;
    std::unique_ptr<ConfigHttp> config_http_;
    /* Where the firmware push has got to, and the image it is sending. Idle is
       the ordinary state; Rebooting is the one where the session going away is
       the expected thing rather than a failure. */
    enum class FirmwarePush { Idle, Beginning, Sending, Finishing, Rebooting };
    FirmwarePush firmware_push_ = FirmwarePush::Idle;
    std::vector<uint8_t> firmware_image_;
    uint32_t firmware_sent_ = 0;
    uint32_t firmware_cookie_ = 0;
    std::mutex config_mutex_;
    std::deque<std::function<void()>> config_jobs_;
    /* What the config page is told about the connection: written on the main
       loop each tick, read by the HTTP thread, which may not touch the
       session. */
    std::atomic<bool> config_connected_{false};
    std::map<uint32_t, ConfigHttp::Reply> config_replies_;
    HidTransport transport_;
    Tray tray_;
    Clipboard clipboard_;
    /* Where files that arrive are written, emptied at start (#56). */
    FileStore files_;
    OutputDispatch dispatch_{*this};

    uint32_t last_tick_{0};
    /* Set while the WM_TIMER beat runs its reads and tick; see WM_TIMER in
       handle. */
    bool in_beat_{false};
    /* The message run() is dispatching, so that WM_TIMER can tell its own
       loop from one nested inside a handler: a modal loop such as the tray
       menu. */
    UINT dispatching_{0};
    /* Set while tick() runs; see there. */
    bool in_tick_{false};
    /* The received percent last logged from a nested loop (#262). */
    uint64_t nested_percent_logged_{UINT64_MAX};
    uint32_t last_rescan_{0};
    bool retry_pending_{false};
    uint32_t retry_at_{0};
    /*
     * Whether the last thing the session said was that bulk may cross. The
     * clipboard has to be told when a session *ends* — its seal and any
     * transfer go with it — and the session reports a state rather than an
     * event, so the transition is worked out here.
     */
    bool bulk_was_allowed_{false};
    /* This PC's sleep, as the board is told it (#293). */
    HostSleep host_sleep_;
    /* What the tray last showed, so the tick only touches it when the transfer
       has actually moved. */
    uint64_t shown_received_{0};
    uint64_t shown_total_{0};
    bool shown_sending_{false};
    uint32_t prefetched_image_id_{0};
    uint32_t prefetched_image_sequence_{0};
};

Helper *Helper::instance_ = nullptr;

void Helper::log(const std::string &message) {
    /* A WIN32-subsystem process has no console, so the log is a file beside
       the helper's other state plus the debugger's stream — both readable on
       a machine where nothing may be installed to read them. */
    if (!debug_logging_) return;
    const std::string line = "[" + std::to_string(now_ms()) + "ms] " + message + "\n";
    if (log_file_) {
        std::fputs(line.c_str(), log_file_);
        std::fflush(log_file_);
    }
    OutputDebugStringA(line.c_str());
}

void Helper::open_log(const wchar_t *mode) {
    /*
     * _wfsopen and not _wfopen_s: the secure variant opens a file
     * non-shareable, which locked this log against every reader while the
     * helper ran. Reading it is the documented way to tell a refused channel
     * from a disconnected device (#114), so a log nobody can open until the
     * helper is quit answers the question only after destroying its subject.
     * _SH_DENYWR keeps this process the only writer and lets anything read.
     */
    log_file_ = _wfsopen(log_path().c_str(), mode, _SH_DENYWR);
}

/* The Debug logging tick. Takes effect at once: on opens helper.log for
   append (no trim, that is a start-time rule), off closes it and keeps it. */
void Helper::set_debug_logging(bool on) {
    const bool saved = debug_logging::set(secrets_.directory(), on);
    if (on) {
        if (!log_file_) open_log(L"a");
        debug_logging_ = true;
    }
    /* Written while the log is still open, so a failed untick is recorded
       too: the next start would otherwise come back on with no reason given. */
    if (!saved) log("could not save the Debug logging choice; it lasts until the helper quits");
    if (!on) {
        if (log_file_) std::fclose(log_file_);
        log_file_ = nullptr;
        debug_logging_ = false;
    }
}

bool Helper::start(HINSTANCE instance) {
    instance_ = this;

    single_instance_ = CreateMutexW(nullptr, TRUE, kInstanceMutex);
    if (!single_instance_ || GetLastError() == ERROR_ALREADY_EXISTS) return false;

    SHCreateDirectoryExW(nullptr, secrets_.directory().c_str(), nullptr);
    /* Read before the first log line, so every line obeys it. The log trim
       runs here and only here: a file left on for days is emptied once it is
       over 5 MB, and never while the helper runs. */
    debug_logging_ = debug_logging::is_on(secrets_.directory());
    std::error_code no_log;
    const std::uintmax_t size = std::filesystem::file_size(log_path(), no_log);
    switch (debug_logging::at_start(debug_logging_, no_log ? 0 : size)) {
    case debug_logging::LogStart::DoNotOpen: break;
    case debug_logging::LogStart::Empty: open_log(L"w"); break;
    case debug_logging::LogStart::Append: open_log(L"a"); break;
    }

    /*
     * Apartment-threaded, for the shell. The startup-folder rung of the
     * autostart ladder writes its shortcut through IShellLink, and the tray
     * lives on this thread — both want an STA, and initialising it once here
     * beats each of them doing it and undoing it around every call.
     */
    CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED | COINIT_DISABLE_OLE1DDE);

    WNDCLASSW window_class{};
    window_class.lpfnWndProc = &Helper::window_proc;
    window_class.hInstance = instance;
    window_class.lpszClassName = kWindowClass;
    if (!RegisterClassW(&window_class)) return false;

    /*
     * A top-level window that is never shown. There is no window worth
     * showing: the helper's whole face is a notification-area icon. Until
     * #208 this was a message-only window (HWND_MESSAGE), and that was the
     * bug: a message-only window receives no broadcast at all, and
     * TaskbarCreated — the message Explorer sends every top-level window when
     * it restarts and has forgotten every tray icon — is a broadcast. So the
     * re-add below never ran, and an Explorer restart left the helper running
     * with no icon.
     *
     * Never shown, so it is in neither Alt-Tab nor the taskbar; the tool-window
     * style makes that so even if something ever showed it. The broadcast
     * WM_DEVICECHANGE now arrives as well as the registered ones; the
     * transport keeps only arrivals and removals, and a rescan is cheap.
     */
    window_ = CreateWindowExW(WS_EX_TOOLWINDOW, kWindowClass, L"", WS_POPUP, 0, 0, 0, 0, nullptr,
                              nullptr, instance, nullptr);
    if (!window_) return false;

    /* Explorer restarting takes every tray icon with it and then asks for them
       back with this message. Without it the helper is invisible until it is
       restarted. */
    taskbar_created_ = RegisterWindowMessageW(L"TaskbarCreated");

    /* Without this, a Modern Standby PC sends no PBT_APMSUSPEND at all: the
       Desktop Activity Moderator only tells processes that opted in (#292,
       docs/research/windows-modern-standby-sleep-signal.md). The handle is
       freed with the process. */
    if (!RegisterSuspendResumeNotification(window_, DEVICE_NOTIFY_WINDOW_HANDLE))
        log("could not register for sleep notifications (error " +
            std::to_string(GetLastError()) + ")");

    /* The screen turning on is the candidate sign that the user, not a
       maintenance wake, ended a sleep (#293). Windows sends the current state
       once at registration. Defined here, not taken from winnt.h, so no
       library has to supply the GUID. */
    static const GUID kConsoleDisplayState = {
        0x6fe69556, 0x704a, 0x47a0, {0x8f, 0x24, 0xc2, 0x8d, 0x93, 0x6f, 0xda, 0x47}};
    if (!RegisterPowerSettingNotification(window_, &kConsoleDisplayState,
                                          DEVICE_NOTIFY_WINDOW_HANDLE))
        log("could not register for screen on/off notifications (error " +
            std::to_string(GetLastError()) + ")");

    SecretStore::Identity identity;
    if (!secrets_.load_identity(identity)) {
        log("could not load or create this helper's key; the system RNG refused");
        return false;
    }
    /* The key id every hello carries, and the value the board's config page
       shows as *Paired helper* (#114) — same spelling, so the two can be
       compared by eye. */
    log("helper key id: " + hex(identity.key_id));

    /*
     * Both halves of "am I paired?", said at startup rather than left to be
     * inferred from what happens next. Without them a helper that pairs and is
     * a stranger again after a restart looks like the board forgetting, and
     * the sitting goes looking at the firmware.
     */
    if (!identity.persisted)
        log("this key could not be written and exists only in memory; pairing will work now and "
            "be gone after a restart, because the next start draws a different key");

    std::vector<uint8_t> board_key = secrets_.load_board_key();
    log(board_key.empty() ? "no stored board key: this helper must pair before it has a session"
                          : "stored board key found: this helper has paired with a board before");

    Identity core_identity;
    core_identity.public_key = identity.public_key;
    core_identity.key_id = identity.key_id;
    /* The one ECDH the core asks a platform for. The HKDF over the result
       stays in the core: a helper deriving its own session keys would be a
       second implementation of the rule both ends must agree on. */
    core_identity.ecdh = [private_key = identity.private_key](const uint8_t *peer,
                                                             uint8_t *shared) {
        return dh_p256_ecdh(private_key.data(), peer, shared);
    };

    session_ = std::make_unique<HelperSession>(
        std::move(core_identity), std::move(board_key),
        [](uint8_t *out, size_t len) {
            /* A short draw would leave the core keying on bytes nobody chose.
               There is nothing to fall back to, so this stops. */
            if (!fill_random(out, len)) std::abort();
        });

    /*
     * The clipboard. `seal_aead()` is null on a machine where CNG will not give
     * up an AES-GCM provider — the service refuses every copy in that case
     * rather than falling back to sending a payload in clear (ADR-0008).
     */
    if (seal_aead() == nullptr)
        log("this machine has no AES-GCM provider; the clipboard cannot be sealed and so will "
            "not be carried");
    clipboard_service_ = std::make_unique<ClipService>(seal_aead(), [](uint8_t *out, size_t len) {
        /* A short draw would key a seal on bytes nobody chose. There is
           nothing to fall back to, so this stops. */
        if (!fill_random(out, len)) std::abort();
    });
    cursor_placement_ = std::make_unique<CursorPlacement>(
        [this](const std::string &message) { log(message); },
        [this](uint8_t type, const std::vector<uint8_t> &body) {
            if (dispatch_.send_payload(type, body, "a cursor-position response") &&
                type == DH_MSG_POS_RESPONSE && !body.empty())
                log("cursor response id=" + std::to_string(body[0]) + " sent");
        });

    config_service_ = std::make_unique<ConfigService>(
        [this](uint8_t type, const std::vector<uint8_t> &body) {
            return dispatch_.send_payload(type, body, "a config request");
        },
        [this](const std::string &message) { log(message); },
        [this](uint32_t cookie, const ConfigService::Answer &answer) {
            /* The push's own answers, before the page's: both ride the same
               service and the same one-request-in-flight rule. */
            if (firmware_push_ != FirmwarePush::Idle && cookie == firmware_cookie_)
                return on_firmware_answer(cookie, answer);
            const auto pending = config_replies_.find(cookie);
            if (pending == config_replies_.end()) return;
            ConfigHttp::Reply reply = std::move(pending->second);
            config_replies_.erase(pending);
            reply(config_api_answer(
                answer.status, std::vector<uint8_t>(answer.value.begin(), answer.value.end())));
        });

    /* Verified bulk frames, straight from the core. Nothing here re-reads the
       stream: decode, tag and replay counter are all upstream of this. */
    session_->set_payload_sink([this](uint8_t type, const uint8_t *body, size_t len) {
        /* This computer just became the active output, by any route (#250). */
        if (type == DH_MSG_ARRIVAL) {
            log("arrival received");
            dispatch_.emit(clipboard_service_->user_is_here());
            return;
        }
        if (dispatch_.peer_status(type, body, len)) return;
        /* A config field asked, written or stored over the session (0x12-0x19). */
        if (config_service_ && config_service_->received(type, body, len, now_ms())) return;
        if (cursor_placement_->received(type, body, len, now_ms())) {
            /* The cursor has come here, so the user is here and a paste is
               possible. Anything the clipboard was holding quietly is put to
               them now (#56). */
            dispatch_.emit(clipboard_service_->user_is_here());
            return;
        }
        dispatch_.emit(clipboard_service_->received(type, body, len));
    });

    Clipboard::Callbacks clipboard_callbacks;
    clipboard_callbacks.log = [this](const std::string &m) { log(m); };
    /*
     * Handed to the service whether or not a session exists to carry it. The
     * service parks a copy until there is one, and gives up out loud after 30s.
     *
     * This used to be `if (!session_->can_send_bulk()) return;`, on the
     * reasoning that a helper cannot both say "connected" and refuse a copy.
     * True, and beside the point: on a link that is reconnecting the helper
     * says "Reconnecting", and the user copies anyway because nobody reads the
     * tray before pressing Ctrl-C. The copy was then dropped here with nothing
     * written down, and the clipboard is read again only when something else is
     * copied — so it was lost for good, silently.
     */
    clipboard_callbacks.local_copy = [this](std::vector<uint8_t> utf8) {
        dispatch_.emit(clipboard_service_->local_copy(ClipKind::Text, utf8));
    };
    clipboard_callbacks.local_image = [this](std::vector<uint8_t> png) {
        dispatch_.emit(clipboard_service_->local_copy(ClipKind::Png, png));
    };
    clipboard_callbacks.local_bundle = [this](std::vector<uint8_t> packed) {
        dispatch_.emit(clipboard_service_->local_copy(ClipKind::Bundle, packed));
    };
    clipboard_callbacks.local_replaced = [this] { abandon_prefetched_image(); };
    clipboard_callbacks.local_files = [this](std::vector<FileEntry> files,
                                             std::function<bool(std::vector<uint8_t> &)> read) {
        /* The list goes out now; `read` is not called until the other
           computer's user accepts the transfer. That is the whole of #56's
           "transfer begins on paste, not on copy". */
        dispatch_.emit(clipboard_service_->local_copy_files(files, std::move(read)));
    };
    clipboard_.attach(window_, std::move(clipboard_callbacks));

    files_.log = [this](const std::string &m) { log(m); };
    /* Emptied at start, and only at start: a helper that crashes never runs an
       exit path, and a timer would delete a file the user is still working on
       (file_store.h). */
    files_.collect_garbage();

    autostart_ = std::make_unique<Autostart>(secrets_.directory(),
                                             [this](const std::string &m) { log(m); });
    autostart_->start(Autostart::launched_by_autostart());

    tray_.attach(window_, tray_callbacks());

    HidTransport::Events events;
    events.log = [this](const std::string &m) { log(m); };
    events.device_appeared = [this](dh_device_identity which) {
        feed(session_->device_appeared(which, now_ms()));
    };
    events.device_disappeared = [this] { feed(session_->device_disappeared(now_ms())); };
    events.channels_acquired = [this](uint8_t count) {
        feed(session_->channels_acquired(count, now_ms()));
    };
    events.acquisition_refused = [this](uint8_t acquired, uint8_t of) {
        feed(session_->acquisition_refused(acquired, of, now_ms()));
    };
    events.received = [this](uint8_t channel, const uint8_t *data, size_t len) {
        feed(session_->received(data, len, now_ms(), channel));
    };
    events.transport_failed = [this](const std::string &reason) {
        feed(session_->transport_failed(reason, now_ms()));
    };

    last_tick_ = last_rescan_ = now_ms();
    /* Runs for the life of the window, so that every modal loop is covered and
       not just the tray menu (#161). */
    SetTimer(window_, kBeatTimerId, kTickMs, nullptr);
    /* No config socket at startup: the page is served only while it is being
       used, and the tray's "Open config page" is what opens it. */
    log("deskhop helper started; waiting for the channel");
    transport_.start(window_, std::move(events));
    return true;
}

int Helper::run() {
    for (;;) {
        std::vector<HANDLE> handles = transport_.wait_handles();
        const DWORD count = static_cast<DWORD>(handles.size());

        const DWORD result = MsgWaitForMultipleObjectsEx(
            count, count ? handles.data() : nullptr, kTickMs, QS_ALLINPUT, MWMO_INPUTAVAILABLE);

        if (result == WAIT_OBJECT_0 + count) {
            MSG message;
            while (PeekMessageW(&message, nullptr, 0, 0, PM_REMOVE)) {
                if (message.message == WM_QUIT) {
                    if (window_ != nullptr) {
                        DestroyWindow(window_);
                        window_ = nullptr;
                    }
                    transport_.stop();
                    if (config_http_) config_http_->stop();
                    clipboard_.detach();
                    tray_.detach();
                    return static_cast<int>(message.wParam);
                }
                TranslateMessage(&message);
                dispatching_ = message.message;
                DispatchMessageW(&message);
                dispatching_ = 0;
            }
        }

        /* Unconditional: a completion that arrived while the loop was in a
           message handler is still sitting there, and its event was consumed
           by whatever woke the wait. */
        transport_.pump_reads();

        const uint32_t now = now_ms();
        if (retry_pending_ && now - retry_at_ < 0x80000000u) {
            retry_pending_ = false;
            /* Only when there is something to acquire and it is not already
               held — the device may have come back on its own in the meantime. */
            if (transport_.has_device() && !transport_.holding_channels()) transport_.acquire();
        }
        /* Unsigned difference, the same shape as the one in tick() and for the
           same reason: GetTickCount64 is truncated to 32 bits here and wraps.
           Guarded on has_device() — nothing found — rather than on
           holding_channels(), so this can never race the retry above, which
           runs only when there *is* something to acquire. */
        if (!transport_.has_device() && now - last_rescan_ >= kRescanMs) {
            last_rescan_ = now;
            transport_.rescan();
            /* Said out loud, because the sweep's own "channel(s) found" line
               cannot say which caller asked for it, and that is exactly what
               validating #157 needs to see: a recovery no device event could
               have delivered. The guard above was false a line ago, so this
               is only ever the rescan's own doing. */
            if (transport_.has_device())
                log("found by the idle rescan, with no device event to prompt it");
        }
        tick(now, false);
    }
}

/*
 * The periodic work, at most once per kTickMs. Called by run() and by the
 * WM_TIMER beat, so a modal loop (the tray menu) does all of it too, not the
 * heartbeat alone (#262).
 */
void Helper::tick(uint32_t now, bool nested) {
    /* Not inside itself, as a cheap safety net: a handler that pumped
       messages under a tick would run a second one on the first one's
       half-done state. Nothing known does since #331. */
    if (in_tick_ || now - last_tick_ < kTickMs - kTickSlackMs) return;
    in_tick_ = true;
    last_tick_ = now;
    feed(session_->tick(now));
    if (config_service_) config_service_->tick(now);
    /* The same test a CFG_* frame goes through, so the page is never told it
       has a board that would then refuse every field. */
    config_connected_.store(session_->can_send_bulk());
    /* The page is served only while it is being used: a tab that was closed, or
       a browser that never reached the socket, and it goes away again instead of
       listening on 127.0.0.1 for the rest of the session. */
    if (config_http_ &&
        (config_http_->close_asked() || config_http_->idle_for(kConfigIdleMs))) {
        config_http_->stop();
        config_http_.reset();
        log("config page: stopped; the tray menu opens it again");
    }
    /* A chance to push the next credit-gated batch. On the tick as well
       as on arriving frames, so a transfer whose last credit grant was
       lost still finishes rather than sitting still. */
    if (session_->can_send_bulk()) dispatch_.emit(clipboard_service_->pump());
    /* And a chance to give up on one that has stopped moving — the far
       helper having crashed leaves this end's session perfectly
       healthy, so nothing else here would ever notice. */
    /* The board's drop totals go with the tick so that an
       abandonment can quote them (#133). Read here rather than held
       there: the board restates them whenever they move, and nothing
       tells the clipboard when that was. */
    dh_device_drops drops{};
    const bool stated = session_->device_drops(&drops);
    dispatch_.emit(clipboard_service_->tick(now, stated ? &drops : nullptr));
    clipboard_.tick(now);

    /* What the tray shows about the arriving transfer, refreshed only
       when it has moved. It changes the icon and tooltip, not the menu, so
       a menu the user has open stays open (#56, #262). */
    uint64_t received = 0;
    uint64_t total = 0;
    if (!clipboard_service_->arriving(nullptr, &received, &total)) {
        received = 0;
        total = 0;
    }
    if (received != shown_received_ || total != shown_total_) {
        shown_received_ = received;
        shown_total_ = total;
        tray_.show_progress(received, total);
    }
    /* Proof on hardware that a transfer moves under an open menu (#262). */
    if (total == 0) {
        nested_percent_logged_ = UINT64_MAX;
    } else if (nested) {
        const uint64_t percent = received * 100u / total;
        if (percent != nested_percent_logged_) {
            nested_percent_logged_ = percent;
            log("in a nested message loop: received " + std::to_string(percent) + "%");
        }
    }
    /* And the send, which the tooltip names (#208). */
    const bool sending = clipboard_service_->awaiting_send();
    if (sending != shown_sending_) {
        shown_sending_ = sending;
        tray_.show_sending(sending);
    }
    in_tick_ = false;
}

static_assert(HostSleep::kSuspend == PBT_APMSUSPEND, "host_sleep.h restates PBT_APMSUSPEND");
static_assert(HostSleep::kResumeSuspend == PBT_APMRESUMESUSPEND,
              "host_sleep.h restates PBT_APMRESUMESUSPEND");

void Helper::send_host_sleep(uint8_t asleep) {
    const std::string name = asleep ? "the asleep report" : "the awake report";
    const uint32_t started = now_ms();
    if (dispatch_.send_payload(DH_MSG_HOST_SLEEP, {asleep}, name))
        log(name + " sent in " + std::to_string(now_ms() - started) + " ms");
}

void Helper::feed(const std::vector<Output> &outputs) {
    dispatch_.apply(outputs);

    /*
     * A session that has gone takes the seal and any transfer with it.
     *
     * Asked of `can_send_bulk` — the *session's* answer — and after every batch
     * of outputs, not of the state the user is shown and not only when that
     * state changes. `dh_helper_allows_bulk` counts RECONNECTING_REPEATEDLY as
     * allowing bulk, and that is precisely the state a teardown lands in once
     * the flap rate has tripped: the session is gone, its keys are cleared, and
     * the state reads true before and after. Worse, the core reports that state
     * only on the transition, so the second and subsequent drops of a burst
     * produce no state output at all. #107 measured 586 teardowns in sixteen
     * hours — the exact condition that trips the rate — so the edge that
     * matters is the one this misses.
     */
    const bool live = session_->can_send_bulk();
    if (bulk_was_allowed_ && !live) {
        dispatch_.emit(clipboard_service_->session_ended());
        /* Whatever the config page was waiting for can never be answered now. */
        if (config_service_) config_service_->session_ended();
        /* A push in flight goes with it. One that had already finished is the
           board rebooting, which is what it was asked to do. */
        if (firmware_push_ == FirmwarePush::Rebooting)
            log("firmware: the board went down to restart into the new image");
        else if (firmware_push_ != FirmwarePush::Idle)
            firmware_push_failed("the session ended partway through");
    }
    if (!bulk_was_allowed_ && live)
        if (firmware_push_ == FirmwarePush::Rebooting) {
            firmware_push_ = FirmwarePush::Idle;
            firmware_image_.clear();
            log("firmware: the board is back");
            tray_.balloon("Firmware updated: the board is on the new image.", false);
        }
        if (const auto awake = host_sleep_.session_started()) send_host_sleep(*awake);
    if (const auto presence = words::session_edge_presence(session_->state(),
                                                           transport_.mode() == Mode::Config,
                                                           bulk_was_allowed_, live))
        show_state(*presence);
    bulk_was_allowed_ = live;
}

void Helper::abandon_prefetched_image() {
    if (prefetched_image_id_ == 0) return;
    const uint32_t id = std::exchange(prefetched_image_id_, 0);
    dispatch_.emit(clipboard_service_->lazy_image_was_replaced(id));
}

/*
 * The config page, on 127.0.0.1.
 *
 * The page is the config page the drive carries (webconfig: the same page with
 * helper_transport.js in place of WebHID), and what it asks becomes CFG_* frames
 * on the session this helper already has — so a setting no longer costs the
 * chord, a reboot, a mounted volume and a Chromium browser.
 *
 * The socket exists only while the page is being used: opened here, from the
 * tray menu, and put back down by tick() once the page has said goodbye or gone
 * quiet. Nothing listens on 127.0.0.1 in between.
 */
void Helper::start_config_page() {
    config_http_ = std::make_unique<ConfigHttp>(
        std::string(kConfigPage), kConfigPort, [this] { return config_connected_.load(); },
        [this](const std::string &message) { log(message); },
        [this](const ApiRequest &request, ConfigHttp::Reply reply) {
            /* The HTTP thread never touches the session: the request is queued
               for the main loop and the reply is called from there. */
            std::lock_guard<std::mutex> lock(config_mutex_);
            config_jobs_.push_back([this, request, reply] { begin_config_request(request, reply); });
            PostMessageW(window_, kConfigJobsMessage, 0, 0);
        });
    if (!config_http_->start()) log("config page: not started; the drive's page is unaffected");
}

void Helper::open_config_page() {
    if (!config_http_ || config_http_->port() == 0) start_config_page();
    if (!config_http_ || config_http_->port() == 0) return;
    const std::wstring url = L"http://127.0.0.1:" + std::to_wstring(config_http_->port()) + L"/";
    if (reinterpret_cast<intptr_t>(ShellExecuteW(window_, L"open", url.c_str(), nullptr, nullptr,
                                                 SW_SHOWNORMAL)) <= 32)
        log("could not open the config page in a browser; it is at 127.0.0.1:" +
            std::to_string(config_http_->port()));
}

/* Fifteen pages a frame: 3840 bytes plus the seven-byte head is inside the
   session's 4 KB payload limit, and it is what the board writes in one pass, so
   a push of the whole 256 KB image is 69 round trips rather than a thousand.
   Sixteen would not fit: 4096 + 7 is a frame the core refuses to build. */
constexpr uint32_t kFirmwarePagesPerFrame = 15u;

void Helper::start_firmware_update() {
    if (firmware_push_ != FirmwarePush::Idle) {
        log("firmware: a push is already running");
        return;
    }

    wchar_t path[MAX_PATH] = L"";
    OPENFILENAMEW ofn{};
    ofn.lStructSize = sizeof ofn;
    ofn.hwndOwner = window_;
    ofn.lpstrFilter = L"Firmware image (*.uf2)\0*.uf2\0All files (*.*)\0*.*\0";
    ofn.lpstrFile = path;
    ofn.nMaxFile = MAX_PATH;
    ofn.lpstrTitle = L"Choose the firmware image to send";
    ofn.Flags = OFN_FILEMUSTEXIST | OFN_PATHMUSTEXIST | OFN_NOCHANGEDIR | OFN_HIDEREADONLY;
    if (!GetOpenFileNameW(&ofn)) {
        log("firmware: no file chosen");
        return;
    }

    const HANDLE file = CreateFileW(path, GENERIC_READ, FILE_SHARE_READ, nullptr, OPEN_EXISTING,
                                    FILE_ATTRIBUTE_NORMAL, nullptr);
    if (file == INVALID_HANDLE_VALUE) {
        firmware_push_failed("the file could not be opened (error " +
                             std::to_string(GetLastError()) + ")");
        return;
    }
    LARGE_INTEGER size{};
    std::vector<uint8_t> bytes;
    /* A .uf2 is half a megabyte for this board; anything past a few megabytes is
       not one, and reading it into memory first is how this stays simple. */
    if (GetFileSizeEx(file, &size) && size.QuadPart > 0 && size.QuadPart <= 4 * 1024 * 1024) {
        bytes.resize(static_cast<size_t>(size.QuadPart));
        DWORD got = 0;
        if (!ReadFile(file, bytes.data(), static_cast<DWORD>(bytes.size()), &got, nullptr) ||
            got != bytes.size())
            bytes.clear();
    }
    CloseHandle(file);
    if (bytes.empty()) {
        firmware_push_failed("the file could not be read");
        return;
    }

    std::vector<uint8_t> image;
    std::string why;
    if (!fw_image_load(bytes, &image, &why)) {
        firmware_push_failed(why);
        return;
    }
    if (!session_->can_send_bulk()) {
        firmware_push_failed("the helper has no session with the board");
        return;
    }

    firmware_image_ = std::move(image);
    firmware_sent_ = 0;
    firmware_push_ = FirmwarePush::Beginning;
    char crc[16];
    std::snprintf(crc, sizeof crc, "%08x", fw_image_crc32(firmware_image_));
    log("firmware: " + std::to_string(firmware_image_.size()) + " bytes, crc 0x" + crc +
        " — sending");
    firmware_cookie_ = config_service_->image_begin(static_cast<uint32_t>(firmware_image_.size()),
                                                    now_ms());
    if (firmware_cookie_ == 0) firmware_push_failed("the begin frame could not be sent");
}

void Helper::send_firmware_pages() {
    const uint32_t total = static_cast<uint32_t>(firmware_image_.size());
    const uint32_t chunk = kFirmwarePagesPerFrame * DH_CFG_IMAGE_PAGE;
    if (firmware_sent_ >= total) {
        firmware_push_ = FirmwarePush::Finishing;
        firmware_cookie_ = config_service_->image_finish(now_ms());
        if (firmware_cookie_ == 0) firmware_push_failed("the finish frame could not be sent");
        return;
    }
    const uint32_t len = std::min(chunk, total - firmware_sent_);
    firmware_push_ = FirmwarePush::Sending;
    firmware_cookie_ = config_service_->image_data(firmware_sent_,
                                                   firmware_image_.data() + firmware_sent_, len,
                                                   now_ms());
    if (firmware_cookie_ == 0) {
        firmware_push_failed("a page frame could not be sent at offset " +
                             std::to_string(firmware_sent_));
        return;
    }
    /* Every eighth of the image, so the log says the push is alive without a
       line for each of the sixty-four frames. */
    if ((firmware_sent_ / chunk) % 8 == 0)
        log("firmware: " + std::to_string(firmware_sent_) + " of " + std::to_string(total));
}

void Helper::on_firmware_answer(uint32_t cookie, const ConfigService::Answer &answer) {
    if (cookie != firmware_cookie_ || firmware_push_ == FirmwarePush::Idle) return;
    if (!answer.ok) {
        const uint8_t kind = ConfigService::image_kind_of(answer);
        const char *what = kind == DH_CFG_IMAGE_KIND_BEGIN  ? "the begin"
                           : kind == DH_CFG_IMAGE_KIND_DATA ? "a page"
                                                            : "the finish";
        firmware_push_failed("the board refused " + std::string(what) + " (status " +
                             std::to_string(static_cast<int>(answer.status)) + ")");
        return;
    }

    /* The board's own account of where its image stands: the offset of the page
       it wants next. Taken from the answer rather than counted here, so a frame
       that was lost and answered late cannot move the push on without it. */
    firmware_sent_ = ConfigService::image_offset_of(answer);
    if (firmware_push_ == FirmwarePush::Finishing) {
        firmware_push_ = FirmwarePush::Rebooting;
        log("firmware: written and verified; the board is restarting into it");
        tray_.balloon("Firmware sent. The board is restarting into it — the other board copies "
                      "the image over by itself.",
                      false);
        return;
    }
    send_firmware_pages();
}

void Helper::firmware_push_failed(const std::string &why) {
    firmware_push_ = FirmwarePush::Idle;
    firmware_image_.clear();
    log("firmware: " + why);
    tray_.balloon("Firmware update failed: " + why);
}

void Helper::drain_config_jobs() {
    for (;;) {
        std::function<void()> job;
        {
            std::lock_guard<std::mutex> lock(config_mutex_);
            if (config_jobs_.empty()) return;
            job = std::move(config_jobs_.front());
            config_jobs_.pop_front();
        }
        job();
    }
}

void Helper::begin_config_request(const ApiRequest &request, ConfigHttp::Reply reply) {
    const ApiAction action = config_api_parse(request);
    const uint32_t now = now_ms();
    uint32_t cookie = 0;
    if (action.kind == ApiAction::Kind::Read)
        cookie = config_service_->read(action.id, now);
    else if (action.kind == ApiAction::Kind::Write)
        cookie = config_service_->write(action.id, action.value.data(), action.value.size(), now);
    else if (action.kind == ApiAction::Kind::Save)
        cookie = config_service_->save(now);
    else if (action.kind == ApiAction::Kind::Service)
        cookie = config_service_->service(action.id, now);
    else if (action.kind == ApiAction::Kind::Trace)
        cookie = config_service_->trace(action.id, action.half, now);

    if (cookie == 0) {
        /* Nothing went out: no session, a request already in flight, or a value
           the frames cannot carry. The page is told, and told which. */
        reply(config_api_refusal(config_service_->busy() ? "a config request is already in flight"
                                                         : "no session with the board"));
        return;
    }
    config_replies_[cookie] = std::move(reply);
}

Tray::Callbacks Helper::tray_callbacks() {
    return Tray::Callbacks{
        [this] { return autostart_->record().enabled; },
        /* Opt-in, and opt back out. Never touched on first run: a portable exe
           that silently writes a logon task is a surprise nobody asked for. */
        [this] {
            if (autostart_->record().enabled) autostart_->disable();
            else autostart_->enable();
        },
        [this] { stop(); },
        /* The paste-side acceptance and abort (#56). */
        [this](uint32_t id) { dispatch_.emit(clipboard_service_->accept_files(id)); },
        [this](uint32_t id) { dispatch_.emit(clipboard_service_->decline_files(id)); },
        [this] { dispatch_.emit(clipboard_service_->abort_receive()); },
        [this] { return clipboard_service_->awaiting_send(); },
        [this] { dispatch_.emit(clipboard_service_->abort_send()); },
        [this](const std::string &m) { log(m); },
        [this] { return debug_logging_; },
        [this] { set_debug_logging(!debug_logging_); },
        [this] { open_config_page(); },
        [this] { start_firmware_update(); },
    };
}

LRESULT Helper::handle(UINT message, WPARAM w, LPARAM l) {
    if (message == taskbar_created_ && taskbar_created_ != 0) {
        /* The shell forgot every icon. Re-assert whatever the current state
           says should be showing. */
        tray_.detach();
        tray_.attach(window_, tray_callbacks());
        show_state(session_->state());
        return 0;
    }

    switch (message) {
    case kConfigJobsMessage:
        /* A request the config page made, queued by the HTTP thread. */
        drain_config_jobs();
        return 0;

    case WM_TIMER:
        /*
         * The heartbeat, kept going while something else owns this thread.
         *
         * `TrackPopupMenu` runs its own message loop and does not return until
         * the user picks or dismisses, so the loop in `run()` — and with it the
         * beat ADR-0004 owes the board — stopped for as long as the tray menu
         * was open. The board evicts a helper it has not heard from for three
         * seconds, so opening the menu to accept a file was the thing that
         * killed the transfer (#161).
         *
         * A timer on this window is dispatched by a modal loop as well as by
         * ours, so this covers every one of them rather than the menu alone.
         * It runs the whole tick, not the beat alone: a transfer should not
         * stall or freeze its percent because the menu is open (#262). The
         * tray's fast menu timer shares this handler, for the reads.
         */
        if (w == kBeatTimerId || w == Tray::kMenuReadTimerId) {
            /* Reads as well as the beat. A helper that sends while a menu is
               open but never *reads* sees nothing from the board and drops the
               session itself ("nothing from the device in 3.0s") — the same
               eviction from the other end. Re-entrancy guarded as a cheap
               safety net: nothing known pumps messages under it since the
               lazy-image wait went (#331). The tray's fast
               timer lands here too while its menu is open, for the reads;
               tick() keeps its own 250 ms pace. */
            if (in_beat_) return 0;
            in_beat_ = true;
            transport_.pump_reads();
            tick(now_ms(), dispatching_ != WM_TIMER);
            in_beat_ = false;
            return 0;
        }
        if (w == Tray::kPromoteTimerId) {
            tray_.on_timer();
            return 0;
        }
        break;
    case WM_DEVICECHANGE:
        /*
         * Any device event re-sweeps, and re-sweeping is also how a refusal
         * recovers. The program that holds the channel *releasing* its handle
         * produces no device notification at all, which is why the capped
         * backoff runs beside this rather than instead of it: passive waiting
         * would be waiting for ever.
         */
        transport_.on_device_change(w, l);
        return TRUE;

    case WM_CLIPBOARDUPDATE:
    case Clipboard::kReadDoneMessage:
        /* Something was copied on this computer, or its read has ended. The
           read runs on its own thread so a slow source app cannot stop the
           heartbeat; what it sends is decided here (clipboard.h, #329). */
        clipboard_.handle(message, l);
        return 0;

    case WM_POWERBROADCAST:
        /*
         * Windows going into and out of sleep, Modern Standby included (#293).
         * HostSleep decides what the board hears. The asleep report goes out
         * inside this handler: DAM freezes this process "a few seconds" after
         * the broadcast, and one write took 0 ms on #292's runs. The awake
         * report usually finds no session, since the board ended it while the
         * PC slept; feed() sends it again when the next session starts.
         *
         * The screen state is logged only, as the fall-back signal should
         * PBT_APMRESUMESUSPEND ever prove wrong (#293).
         */
        if (w == PBT_APMSUSPEND) {
            log("Windows is going to sleep (PBT_APMSUSPEND)");
        } else if (w == PBT_APMRESUMEAUTOMATIC) {
            log("Windows woke up (PBT_APMRESUMEAUTOMATIC)");
        } else if (w == PBT_APMRESUMESUSPEND) {
            log("Windows woke up for the user (PBT_APMRESUMESUSPEND)");
        } else if (w == PBT_POWERSETTINGCHANGE) {
            /* Only GUID_CONSOLE_DISPLAY_STATE is registered. Data is a DWORD:
               0 off, 1 on, 2 dimmed. */
            const auto *setting = reinterpret_cast<const POWERBROADCAST_SETTING *>(l);
            if (setting->DataLength == sizeof(DWORD)) {
                const DWORD state = *reinterpret_cast<const DWORD *>(setting->Data);
                log(std::string("screen ") +
                    (state == 0 ? "off" : state == 1 ? "on" : state == 2 ? "dimmed" : "state ?") +
                    " (GUID_CONSOLE_DISPLAY_STATE " + std::to_string(state) + ")");
            }
        }
        if (const auto asleep = host_sleep_.power(static_cast<unsigned>(w))) {
            send_host_sleep(*asleep);
            /* And a session lost to the sleep is not a flapping link (#297). */
            if (session_) session_->host_sleep(*asleep != 0, now_ms());
        }
        return TRUE;

    case Tray::kCallbackMessage:
        tray_.on_callback(l);
        return 0;

    case WM_CLOSE:
    case WM_ENDSESSION:
        stop();
        return 0;

    case WM_DESTROY:
        stop();
        return 0;

    default:
        break;
    }
    return DefWindowProcW(window_, message, w, l);
}

LRESULT CALLBACK Helper::window_proc(HWND window, UINT message, WPARAM w, LPARAM l) {
    if (instance_ && instance_->window_ == window) return instance_->handle(message, w, l);
    return DefWindowProcW(window, message, w, l);
}

} // namespace deskhop

int WINAPI wWinMain(HINSTANCE instance, HINSTANCE, LPWSTR, int) {
    deskhop::Helper helper;
    if (!helper.start(instance)) return 1;
    return helper.run();
}
