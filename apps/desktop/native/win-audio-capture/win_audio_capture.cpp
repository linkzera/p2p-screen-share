#ifndef NOMINMAX
#define NOMINMAX
#endif
#ifndef WIN32_LEAN_AND_MEAN
#define WIN32_LEAN_AND_MEAN
#endif
#ifndef _WIN32_WINNT
#define _WIN32_WINNT 0x0A00
#endif

#include <windows.h>
#include <objidlbase.h>
#include <propidl.h>
#include <mmreg.h>
#include <audioclient.h>
#include <audioclientactivationparams.h>
#include <audiopolicy.h>
#include <dwmapi.h>
#include <mmdeviceapi.h>
#include <psapi.h>
#include <tlhelp32.h>
#include <fcntl.h>
#include <io.h>

#include <algorithm>
#include <atomic>
#include <cctype>
#include <chrono>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <cstring>
#include <deque>
#include <iostream>
#include <map>
#include <memory>
#include <mutex>
#include <set>
#include <string>
#include <thread>
#include <unordered_map>
#include <vector>

#pragma comment(lib, "ole32.lib")
#pragma comment(lib, "mmdevapi.lib")
#pragma comment(lib, "user32.lib")
#pragma comment(lib, "psapi.lib")
#pragma comment(lib, "dwmapi.lib")
#pragma comment(lib, "propsys.lib")

namespace {

constexpr DWORD kSampleRate = 48000;
constexpr WORD kChannels = 2;

std::string wideToUtf8(const std::wstring& wide) {
  if (wide.empty()) return {};
  int sizeNeeded = WideCharToMultiByte(
      CP_UTF8, 0, wide.data(), static_cast<int>(wide.size()), nullptr, 0, nullptr, nullptr);
  if (sizeNeeded <= 0) return {};
  std::string result(static_cast<size_t>(sizeNeeded), '\0');
  WideCharToMultiByte(CP_UTF8, 0, wide.data(), static_cast<int>(wide.size()), result.data(),
                      sizeNeeded, nullptr, nullptr);
  return result;
}

std::string escapeJson(const std::string& input) {
  std::string out;
  out.reserve(input.size() + 8);
  for (unsigned char c : input) {
    switch (c) {
      case '"':
        out += "\\\"";
        break;
      case '\\':
        out += "\\\\";
        break;
      case '\b':
        out += "\\b";
        break;
      case '\f':
        out += "\\f";
        break;
      case '\n':
        out += "\\n";
        break;
      case '\r':
        out += "\\r";
        break;
      case '\t':
        out += "\\t";
        break;
      default:
        if (c < 0x20) {
          char buf[8];
          std::snprintf(buf, sizeof(buf), "\\u%04x", static_cast<unsigned int>(c));
          out += buf;
        } else {
          out.push_back(static_cast<char>(c));
        }
        break;
    }
  }
  return out;
}

std::string toLowerAscii(std::string s) {
  for (char& ch : s) {
    ch = static_cast<char>(std::tolower(static_cast<unsigned char>(ch)));
  }
  return s;
}

std::string stripExeSuffix(const std::string& binary) {
  if (binary.size() > 4) {
    std::string tail = toLowerAscii(binary.substr(binary.size() - 4));
    if (tail == ".exe") {
      return binary.substr(0, binary.size() - 4);
    }
  }
  return binary;
}

std::string getProcessBinaryName(DWORD pid) {
  if (pid == 0) return {};
  HANDLE proc = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
  if (!proc) return {};

  std::wstring buffer(1024, L'\0');
  DWORD size = static_cast<DWORD>(buffer.size());
  std::string result;
  if (QueryFullProcessImageNameW(proc, 0, buffer.data(), &size) && size > 0) {
    buffer.resize(size);
    size_t slash = buffer.find_last_of(L"\\/");
    std::wstring fileName = (slash == std::wstring::npos) ? buffer : buffer.substr(slash + 1);
    result = wideToUtf8(fileName);
  }
  CloseHandle(proc);
  return result;
}

struct ProcessSnapshotMap {
  std::unordered_map<DWORD, DWORD> parents;
  std::unordered_map<DWORD, std::string> exeNames;
};

ProcessSnapshotMap buildProcessSnapshotMap() {
  ProcessSnapshotMap snapMap;
  HANDLE snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
  if (snap == INVALID_HANDLE_VALUE) return snapMap;

  PROCESSENTRY32W entry{};
  entry.dwSize = sizeof(entry);
  if (Process32FirstW(snap, &entry)) {
    do {
      snapMap.parents[entry.th32ProcessID] = entry.th32ParentProcessID;
      snapMap.exeNames[entry.th32ProcessID] = wideToUtf8(entry.szExeFile);
    } while (Process32NextW(snap, &entry));
  }
  CloseHandle(snap);
  return snapMap;
}

std::string getBinaryNameFromSnapshot(DWORD pid, const ProcessSnapshotMap& snapMap) {
  auto it = snapMap.exeNames.find(pid);
  if (it != snapMap.exeNames.end() && !it->second.empty()) {
    return it->second;
  }
  return getProcessBinaryName(pid);
}

std::map<DWORD, DWORD> buildParentPidMap() {
  std::map<DWORD, DWORD> parents;
  HANDLE snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
  if (snap == INVALID_HANDLE_VALUE) return parents;

  PROCESSENTRY32W entry{};
  entry.dwSize = sizeof(entry);
  if (Process32FirstW(snap, &entry)) {
    do {
      parents[entry.th32ProcessID] = entry.th32ParentProcessID;
    } while (Process32NextW(snap, &entry));
  }
  CloseHandle(snap);
  return parents;
}

bool isExcludedBinaryName(const std::string& binary, const std::vector<std::string>& excludedTokens) {
  if (binary.empty() || excludedTokens.empty()) return false;
  std::string normalized = toLowerAscii(stripExeSuffix(binary));
  for (const auto& token : excludedTokens) {
    if (!token.empty() && normalized.find(toLowerAscii(token)) != std::string::npos) {
      return true;
    }
  }
  return false;
}

bool isProcessOrAncestorExcludedSnap(DWORD pid,
                                     DWORD excludePid,
                                     const std::vector<std::string>& excludedTokens,
                                     const ProcessSnapshotMap& snapMap) {
  if (pid == 0) return false;
  DWORD cursor = pid;
  for (int depth = 0; depth < 10 && cursor != 0; ++depth) {
    if (excludePid != 0 && cursor == excludePid) {
      return true;
    }
    if (!excludedTokens.empty()) {
      std::string bin = getBinaryNameFromSnapshot(cursor, snapMap);
      if (isExcludedBinaryName(bin, excludedTokens)) {
        return true;
      }
    }
    auto it = snapMap.parents.find(cursor);
    if (it == snapMap.parents.end() || it->second == 0 || it->second == cursor) {
      break;
    }
    cursor = it->second;
  }
  return false;
}

bool hasAnyThirdPartyExcludedProcessRunningSnap(DWORD selfPid,
                                                const std::vector<std::string>& excludedTokens,
                                                const ProcessSnapshotMap& snapMap) {
  if (excludedTokens.empty()) return false;
  for (const auto& kv : snapMap.exeNames) {
    DWORD pid = kv.first;
    if (pid == 0 || pid == selfPid) continue;

    bool isOwnTree = false;
    DWORD cursor = pid;
    for (int depth = 0; depth < 10 && cursor != 0; ++depth) {
      if (cursor == selfPid) {
        isOwnTree = true;
        break;
      }
      auto it = snapMap.parents.find(cursor);
      if (it == snapMap.parents.end() || it->second == 0 || it->second == cursor) {
        break;
      }
      cursor = it->second;
    }
    if (isOwnTree) continue;

    if (isExcludedBinaryName(kv.second, excludedTokens)) {
      return true;
    }
  }
  return false;
}

DWORD resolveRootAudioPidSnap(DWORD audioPid, const ProcessSnapshotMap& snapMap) {
  if (audioPid == 0) return 0;
  std::string audioBinaryLower = toLowerAscii(getBinaryNameFromSnapshot(audioPid, snapMap));
  if (audioBinaryLower.empty()) return audioPid;

  DWORD rootPid = audioPid;
  DWORD cursor = audioPid;
  for (int depth = 0; depth < 8; ++depth) {
    auto it = snapMap.parents.find(cursor);
    if (it == snapMap.parents.end() || it->second == 0 || it->second == cursor) {
      break;
    }
    DWORD parentPid = it->second;
    std::string parentBinaryLower = toLowerAscii(getBinaryNameFromSnapshot(parentPid, snapMap));
    if (parentBinaryLower == audioBinaryLower) {
      rootPid = parentPid;
      cursor = parentPid;
    } else {
      break;
    }
  }
  return rootPid;
}

bool isProcessOrAncestorExcluded(DWORD pid,
                                 DWORD excludePid,
                                 const std::vector<std::string>& excludedTokens,
                                 const std::map<DWORD, DWORD>& parentMap) {
  if (pid == 0) return false;
  DWORD cursor = pid;
  for (int depth = 0; depth < 10 && cursor != 0; ++depth) {
    if (excludePid != 0 && cursor == excludePid) {
      return true;
    }
    if (!excludedTokens.empty()) {
      std::string bin = getProcessBinaryName(cursor);
      if (isExcludedBinaryName(bin, excludedTokens)) {
        return true;
      }
    }
    auto it = parentMap.find(cursor);
    if (it == parentMap.end() || it->second == 0 || it->second == cursor) {
      break;
    }
    cursor = it->second;
  }
  return false;
}

bool hasAnyThirdPartyExcludedProcessRunning(DWORD selfPid,
                                            const std::vector<std::string>& excludedTokens,
                                            const std::map<DWORD, DWORD>& parentMap) {
  if (excludedTokens.empty()) return false;
  HANDLE snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
  if (snap == INVALID_HANDLE_VALUE) return false;

  bool found = false;
  PROCESSENTRY32W entry{};
  entry.dwSize = sizeof(entry);
  if (Process32FirstW(snap, &entry)) {
    do {
      DWORD pid = entry.th32ProcessID;
      if (pid == 0 || pid == selfPid) continue;

      // Check whether this process is part of our own process tree.
      bool isOwnTree = false;
      DWORD cursor = pid;
      for (int depth = 0; depth < 10 && cursor != 0; ++depth) {
        if (cursor == selfPid) {
          isOwnTree = true;
          break;
        }
        auto it = parentMap.find(cursor);
        if (it == parentMap.end() || it->second == 0 || it->second == cursor) {
          break;
        }
        cursor = it->second;
      }
      if (isOwnTree) continue;

      std::string exeName = wideToUtf8(entry.szExeFile);
      if (isExcludedBinaryName(exeName, excludedTokens)) {
        found = true;
        break;
      }
    } while (Process32NextW(snap, &entry));
  }

  CloseHandle(snap);
  return found;
}

DWORD resolveRootAudioPid(DWORD audioPid, const std::map<DWORD, DWORD>& parentMap) {
  if (audioPid == 0) return 0;
  std::string audioBinaryLower = toLowerAscii(getProcessBinaryName(audioPid));
  if (audioBinaryLower.empty()) return audioPid;

  DWORD rootPid = audioPid;
  DWORD cursor = audioPid;
  for (int depth = 0; depth < 8; ++depth) {
    auto it = parentMap.find(cursor);
    if (it == parentMap.end() || it->second == 0 || it->second == cursor) {
      break;
    }
    DWORD parentPid = it->second;
    std::string parentBinaryLower = toLowerAscii(getProcessBinaryName(parentPid));
    if (parentBinaryLower == audioBinaryLower) {
      rootPid = parentPid;
      cursor = parentPid;
    } else {
      break;
    }
  }
  return rootPid;
}

struct UwpChildSearch {
  DWORD hostPid;
  DWORD coreWindowPid = 0;
  DWORD fallbackChildPid = 0;
};

BOOL CALLBACK enumChildProcForUwp(HWND child, LPARAM lParam) {
  auto* ctx = reinterpret_cast<UwpChildSearch*>(lParam);
  DWORD childPid = 0;
  GetWindowThreadProcessId(child, &childPid);
  if (childPid != 0 && childPid != ctx->hostPid) {
    wchar_t className[128] = {};
    if (GetClassNameW(child, className, 128) > 0 &&
        wcscmp(className, L"Windows.UI.Core.CoreWindow") == 0) {
      ctx->coreWindowPid = childPid;
      return FALSE;
    }
    if (ctx->fallbackChildPid == 0) {
      ctx->fallbackChildPid = childPid;
    }
  }
  return TRUE;
}

DWORD resolveWindowPid(HWND hwnd) {
  if (!hwnd || !IsWindow(hwnd)) return 0;
  DWORD pid = 0;
  GetWindowThreadProcessId(hwnd, &pid);
  if (pid == 0) return 0;

  std::string binary = toLowerAscii(getProcessBinaryName(pid));
  if (binary == "applicationframehost.exe") {
    UwpChildSearch search{pid, 0, 0};
    EnumChildWindows(hwnd, enumChildProcForUwp, reinterpret_cast<LPARAM>(&search));
    if (search.coreWindowPid != 0) return search.coreWindowPid;
    if (search.fallbackChildPid != 0) return search.fallbackChildPid;
  }
  return pid;
}

struct WindowEntry {
  DWORD pid;
  std::string hwndStr;
  std::string title;
};

BOOL CALLBACK enumTopLevelWindows(HWND hwnd, LPARAM lParam) {
  if (!IsWindowVisible(hwnd)) return TRUE;

  LONG_PTR exStyle = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
  if (exStyle & WS_EX_TOOLWINDOW) return TRUE;

  int cloaked = 0;
  if (SUCCEEDED(DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, &cloaked, sizeof(cloaked))) &&
      cloaked != 0) {
    return TRUE;
  }

  int len = GetWindowTextLengthW(hwnd);
  if (len <= 0) return TRUE;

  std::wstring titleBuf(static_cast<size_t>(len) + 1, L'\0');
  int copied = GetWindowTextW(hwnd, titleBuf.data(), len + 1);
  if (copied <= 0) return TRUE;
  titleBuf.resize(static_cast<size_t>(copied));

  DWORD pid = resolveWindowPid(hwnd);
  if (pid == 0) return TRUE;

  auto* list = reinterpret_cast<std::vector<WindowEntry>*>(lParam);
  auto hwndDecimal = std::to_string(reinterpret_cast<uintptr_t>(hwnd));
  list->push_back(WindowEntry{pid, hwndDecimal, wideToUtf8(titleBuf)});
  return TRUE;
}

std::set<DWORD> listActiveAudioSessionPidsNoCoInit() {
  std::set<DWORD> pids;

  IMMDeviceEnumerator* enumerator = nullptr;
  IMMDevice* device = nullptr;
  IAudioSessionManager2* sessionMgr = nullptr;
  IAudioSessionEnumerator* sessionEnum = nullptr;

  if (SUCCEEDED(CoCreateInstance(__uuidof(MMDeviceEnumerator), nullptr, CLSCTX_ALL,
                                 __uuidof(IMMDeviceEnumerator),
                                 reinterpret_cast<void**>(&enumerator))) &&
      enumerator) {
    if (SUCCEEDED(enumerator->GetDefaultAudioEndpoint(eRender, eConsole, &device)) && device) {
      if (SUCCEEDED(device->Activate(__uuidof(IAudioSessionManager2), CLSCTX_ALL, nullptr,
                                     reinterpret_cast<void**>(&sessionMgr))) &&
          sessionMgr) {
        if (SUCCEEDED(sessionMgr->GetSessionEnumerator(&sessionEnum)) && sessionEnum) {
          int count = 0;
          if (SUCCEEDED(sessionEnum->GetCount(&count))) {
            for (int i = 0; i < count; ++i) {
              IAudioSessionControl* ctrl = nullptr;
              if (SUCCEEDED(sessionEnum->GetSession(i, &ctrl)) && ctrl) {
                AudioSessionState state = AudioSessionStateInactive;
                IAudioSessionControl2* ctrl2 = nullptr;
                if (SUCCEEDED(ctrl->GetState(&state)) && state != AudioSessionStateExpired &&
                    SUCCEEDED(ctrl->QueryInterface(__uuidof(IAudioSessionControl2),
                                                   reinterpret_cast<void**>(&ctrl2))) &&
                    ctrl2) {
                  DWORD sessionPid = 0;
                  if (SUCCEEDED(ctrl2->GetProcessId(&sessionPid)) && sessionPid != 0) {
                    pids.insert(sessionPid);
                  }
                  ctrl2->Release();
                }
                ctrl->Release();
              }
            }
          }
          sessionEnum->Release();
        }
        sessionMgr->Release();
      }
      device->Release();
    }
    enumerator->Release();
  }

  return pids;
}

std::set<DWORD> listActiveAudioSessionPids() {
  HRESULT hrInit = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  bool shouldUninit = SUCCEEDED(hrInit);
  std::set<DWORD> pids = listActiveAudioSessionPidsNoCoInit();
  if (shouldUninit) {
    CoUninitialize();
  }
  return pids;
}

struct AppListItem {
  DWORD pid = 0;
  std::string binary;
  std::string appName;
  std::string mediaName;
  std::vector<std::string> hwnds;
  bool hasAudio = false;
};

int runListCommand(DWORD excludePid, const std::vector<std::string>& excludedTokens) {
  std::vector<WindowEntry> windows;
  EnumWindows(enumTopLevelWindows, reinterpret_cast<LPARAM>(&windows));

  std::set<DWORD> audioPids = listActiveAudioSessionPids();
  std::map<DWORD, DWORD> parentMap = buildParentPidMap();

  std::map<DWORD, AppListItem> itemsByPid;
  auto ensureItem = [&](DWORD pid) -> AppListItem& {
    auto it = itemsByPid.find(pid);
    if (it != itemsByPid.end()) return it->second;

    AppListItem item;
    item.pid = pid;
    item.binary = getProcessBinaryName(pid);
    item.appName = item.binary.empty() ? ("PID " + std::to_string(pid)) : stripExeSuffix(item.binary);
    return itemsByPid.emplace(pid, std::move(item)).first->second;
  };

  for (const auto& win : windows) {
    if (win.pid == 0 || isProcessOrAncestorExcluded(win.pid, excludePid, excludedTokens, parentMap)) {
      continue;
    }
    AppListItem& item = ensureItem(win.pid);
    if (item.mediaName.empty()) {
      item.mediaName = win.title;
    }
    if (std::find(item.hwnds.begin(), item.hwnds.end(), win.hwndStr) == item.hwnds.end()) {
      item.hwnds.push_back(win.hwndStr);
    }
  }

  // Associate child audio sessions (e.g. Chromium utility/renderer subprocesses) with
  // the ancestor process that owns a visible window with the same executable name.
  for (DWORD audioPid : audioPids) {
    if (audioPid == 0 || isProcessOrAncestorExcluded(audioPid, excludePid, excludedTokens, parentMap)) {
      continue;
    }
    std::string audioBinaryLower = toLowerAscii(getProcessBinaryName(audioPid));

    DWORD matchedAncestor = 0;
    DWORD cursor = audioPid;
    for (int depth = 0; depth < 8; ++depth) {
      auto itemIt = itemsByPid.find(cursor);
      if (itemIt != itemsByPid.end()) {
        std::string candidateLower = toLowerAscii(itemIt->second.binary);
        if (cursor == audioPid || (!audioBinaryLower.empty() && candidateLower == audioBinaryLower)) {
          matchedAncestor = cursor;
          break;
        }
      }
      auto parentIt = parentMap.find(cursor);
      if (parentIt == parentMap.end() || parentIt->second == 0 || parentIt->second == cursor) {
        break;
      }
      cursor = parentIt->second;
    }

    DWORD targetPid = matchedAncestor != 0 ? matchedAncestor : audioPid;
    if (isProcessOrAncestorExcluded(targetPid, excludePid, excludedTokens, parentMap)) continue;
    AppListItem& item = ensureItem(targetPid);
    item.hasAudio = true;
  }

  std::vector<AppListItem> sorted;
  sorted.reserve(itemsByPid.size());
  for (auto& kv : itemsByPid) {
    sorted.push_back(std::move(kv.second));
  }

  std::sort(sorted.begin(), sorted.end(), [](const AppListItem& a, const AppListItem& b) {
    if (a.hasAudio != b.hasAudio) return a.hasAudio > b.hasAudio;
    std::string aName = toLowerAscii(a.appName);
    std::string bName = toLowerAscii(b.appName);
    if (aName != bName) return aName < bName;
    return a.pid < b.pid;
  });

  std::string json = "[";
  for (size_t i = 0; i < sorted.size(); ++i) {
    const auto& item = sorted[i];
    if (i > 0) json += ",";
    json += "{";
    json += "\"index\":" + std::to_string(item.pid) + ",";
    json += "\"pid\":\"" + std::to_string(item.pid) + "\",";
    json += "\"appName\":\"" + escapeJson(item.appName) + "\",";
    json += "\"mediaName\":\"" + escapeJson(item.mediaName) + "\",";
    json += "\"binary\":" + (item.binary.empty() ? "null" : ("\"" + escapeJson(item.binary) + "\"")) + ",";
    json += "\"hwnds\":[";
    for (size_t h = 0; h < item.hwnds.size(); ++h) {
      if (h > 0) json += ",";
      json += "\"" + escapeJson(item.hwnds[h]) + "\"";
    }
    json += "],";
    json += "\"hasAudio\":" + std::string(item.hasAudio ? "true" : "false");
    json += "}";
  }
  json += "]\n";

  std::fwrite(json.data(), 1, json.size(), stdout);
  std::fflush(stdout);
  return 0;
}

class ProcessLoopbackActivationHandler : public IActivateAudioInterfaceCompletionHandler,
                                        public IAgileObject {
 public:
  explicit ProcessLoopbackActivationHandler(HANDLE completedEvent)
      : m_refCount(1), m_completedEvent(completedEvent) {}

  STDMETHODIMP QueryInterface(REFIID riid, void** ppv) override {
    if (!ppv) return E_POINTER;
    if (riid == __uuidof(IUnknown) || riid == __uuidof(IActivateAudioInterfaceCompletionHandler)) {
      *ppv = static_cast<IActivateAudioInterfaceCompletionHandler*>(this);
      AddRef();
      return S_OK;
    }
    if (riid == __uuidof(IAgileObject)) {
      *ppv = static_cast<IAgileObject*>(this);
      AddRef();
      return S_OK;
    }
    *ppv = nullptr;
    return E_NOINTERFACE;
  }

  STDMETHODIMP_(ULONG) AddRef() override {
    return static_cast<ULONG>(InterlockedIncrement(&m_refCount));
  }

  STDMETHODIMP_(ULONG) Release() override {
    ULONG ref = static_cast<ULONG>(InterlockedDecrement(&m_refCount));
    if (ref == 0) {
      delete this;
    }
    return ref;
  }

  STDMETHODIMP ActivateCompleted(IActivateAudioInterfaceAsyncOperation* operation) override {
    HRESULT hrActivate = E_FAIL;
    IUnknown* punkAudio = nullptr;
    HRESULT hr = operation->GetActivateResult(&hrActivate, &punkAudio);
    if (SUCCEEDED(hr) && SUCCEEDED(hrActivate) && punkAudio) {
      punkAudio->QueryInterface(__uuidof(IAudioClient), reinterpret_cast<void**>(&m_audioClient));
      m_activateHr = hrActivate;
    } else {
      m_activateHr = FAILED(hr) ? hr : hrActivate;
    }

    if (punkAudio) {
      punkAudio->Release();
    }
    if (m_completedEvent) {
      SetEvent(m_completedEvent);
    }
    return S_OK;
  }

  IAudioClient* detachAudioClient() {
    IAudioClient* client = m_audioClient;
    m_audioClient = nullptr;
    return client;
  }

  HRESULT activateHr() const { return m_activateHr; }

 private:
  ~ProcessLoopbackActivationHandler() {
    if (m_audioClient) {
      m_audioClient->Release();
      m_audioClient = nullptr;
    }
  }

  LONG m_refCount;
  HANDLE m_completedEvent;
  IAudioClient* m_audioClient = nullptr;
  HRESULT m_activateHr = E_FAIL;
};

HANDLE g_stopEvent = nullptr;

BOOL WINAPI consoleCtrlHandler(DWORD) {
  if (g_stopEvent) {
    SetEvent(g_stopEvent);
  }
  return TRUE;
}

int runCaptureCommand(DWORD targetPid, bool includeTree) {
  if (targetPid == 0) {
    std::fprintf(stderr, "Invalid target PID for WASAPI process loopback.\n");
    return 2;
  }

  if (_setmode(_fileno(stdout), _O_BINARY) == -1) {
    std::fprintf(stderr, "Failed to switch stdout to binary mode.\n");
    return 1;
  }

  HRESULT hrCo = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  bool shouldUninit = SUCCEEDED(hrCo);

  HANDLE hStopEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
  HANDLE hActivateEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
  HANDLE hSampleEvent = CreateEventW(nullptr, FALSE, FALSE, nullptr);
  if (!hStopEvent || !hActivateEvent || !hSampleEvent) {
    std::fprintf(stderr, "Failed to create Win32 synchronization events.\n");
    if (hStopEvent) CloseHandle(hStopEvent);
    if (hActivateEvent) CloseHandle(hActivateEvent);
    if (hSampleEvent) CloseHandle(hSampleEvent);
    if (shouldUninit) CoUninitialize();
    return 1;
  }

  g_stopEvent = hStopEvent;
  SetConsoleCtrlHandler(consoleCtrlHandler, TRUE);

  // Parent process (Electron) closes stdin when stopping capture or exiting.
  std::thread stdinWatcher([hStopEvent]() {
    char buf[64];
    while (std::fread(buf, 1, sizeof(buf), stdin) > 0) {
      // Drain until EOF
    }
    SetEvent(hStopEvent);
  });
  stdinWatcher.detach();

  AUDIOCLIENT_ACTIVATION_PARAMS activationParams{};
  activationParams.ActivationType = AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK;
  activationParams.ProcessLoopbackParams.TargetProcessId = targetPid;
  activationParams.ProcessLoopbackParams.ProcessLoopbackMode =
      includeTree ? PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
                  : PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE;

  PROPVARIANT activateProp{};
  activateProp.vt = VT_BLOB;
  activateProp.blob.cbSize = sizeof(activationParams);
  activateProp.blob.pBlobData = reinterpret_cast<BYTE*>(&activationParams);

  auto* handler = new ProcessLoopbackActivationHandler(hActivateEvent);
  IActivateAudioInterfaceAsyncOperation* asyncOp = nullptr;

  HRESULT hr = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                                           __uuidof(IAudioClient), &activateProp, handler,
                                           &asyncOp);
  if (FAILED(hr)) {
    std::fprintf(stderr, "ActivateAudioInterfaceAsync failed (hr=0x%08lx).\n",
                 static_cast<unsigned long>(hr));
    handler->Release();
    CloseHandle(hSampleEvent);
    CloseHandle(hActivateEvent);
    CloseHandle(hStopEvent);
    if (shouldUninit) CoUninitialize();
    return 1;
  }

  HANDLE activateWaitHandles[2] = {hActivateEvent, hStopEvent};
  DWORD waitRes = WaitForMultipleObjects(2, activateWaitHandles, FALSE, 10000);
  if (asyncOp) {
    asyncOp->Release();
    asyncOp = nullptr;
  }

  if (waitRes != WAIT_OBJECT_0) {
    handler->Release();
    CloseHandle(hSampleEvent);
    CloseHandle(hActivateEvent);
    CloseHandle(hStopEvent);
    if (shouldUninit) CoUninitialize();
    return waitRes == WAIT_OBJECT_0 + 1 ? 0 : 1;
  }

  IAudioClient* audioClient = handler->detachAudioClient();
  HRESULT activateHr = handler->activateHr();
  handler->Release();

  if (!audioClient || FAILED(activateHr)) {
    std::fprintf(stderr, "Process loopback activation failed (hr=0x%08lx).\n",
                 static_cast<unsigned long>(activateHr));
    if (audioClient) audioClient->Release();
    CloseHandle(hSampleEvent);
    CloseHandle(hActivateEvent);
    CloseHandle(hStopEvent);
    if (shouldUninit) CoUninitialize();
    return 1;
  }

  WAVEFORMATEX floatFormat{};
  floatFormat.wFormatTag = WAVE_FORMAT_IEEE_FLOAT;
  floatFormat.nChannels = kChannels;
  floatFormat.nSamplesPerSec = kSampleRate;
  floatFormat.wBitsPerSample = 32;
  floatFormat.nBlockAlign = (kChannels * 32) / 8;
  floatFormat.nAvgBytesPerSec = kSampleRate * floatFormat.nBlockAlign;
  floatFormat.cbSize = 0;

  WAVEFORMATEX pcm16Format{};
  pcm16Format.wFormatTag = WAVE_FORMAT_PCM;
  pcm16Format.nChannels = kChannels;
  pcm16Format.nSamplesPerSec = kSampleRate;
  pcm16Format.wBitsPerSample = 16;
  pcm16Format.nBlockAlign = (kChannels * 16) / 8;
  pcm16Format.nAvgBytesPerSec = kSampleRate * pcm16Format.nBlockAlign;
  pcm16Format.cbSize = 0;

  const REFERENCE_TIME bufferDuration = 200000; // 20 ms
  bool isInt16Fallback = false;

  DWORD baseFlags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
  DWORD convertFlags =
      baseFlags | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

  hr = audioClient->Initialize(AUDCLNT_SHAREMODE_SHARED, baseFlags, bufferDuration, 0,
                               &floatFormat, nullptr);
  if (FAILED(hr)) {
    hr = audioClient->Initialize(AUDCLNT_SHAREMODE_SHARED, convertFlags, bufferDuration, 0,
                                 &floatFormat, nullptr);
  }
  if (FAILED(hr)) {
    hr = audioClient->Initialize(AUDCLNT_SHAREMODE_SHARED, convertFlags, bufferDuration, 0,
                                 &pcm16Format, nullptr);
    isInt16Fallback = SUCCEEDED(hr);
  }

  if (FAILED(hr)) {
    std::fprintf(stderr, "IAudioClient::Initialize failed (hr=0x%08lx).\n",
                 static_cast<unsigned long>(hr));
    audioClient->Release();
    CloseHandle(hSampleEvent);
    CloseHandle(hActivateEvent);
    CloseHandle(hStopEvent);
    if (shouldUninit) CoUninitialize();
    return 1;
  }

  hr = audioClient->SetEventHandle(hSampleEvent);
  if (FAILED(hr)) {
    std::fprintf(stderr, "IAudioClient::SetEventHandle failed (hr=0x%08lx).\n",
                 static_cast<unsigned long>(hr));
    audioClient->Release();
    CloseHandle(hSampleEvent);
    CloseHandle(hActivateEvent);
    CloseHandle(hStopEvent);
    if (shouldUninit) CoUninitialize();
    return 1;
  }

  IAudioCaptureClient* captureClient = nullptr;
  hr = audioClient->GetService(__uuidof(IAudioCaptureClient),
                               reinterpret_cast<void**>(&captureClient));
  if (FAILED(hr) || !captureClient) {
    std::fprintf(stderr, "Failed to acquire IAudioCaptureClient (hr=0x%08lx).\n",
                 static_cast<unsigned long>(hr));
    audioClient->Release();
    CloseHandle(hSampleEvent);
    CloseHandle(hActivateEvent);
    CloseHandle(hStopEvent);
    if (shouldUninit) CoUninitialize();
    return 1;
  }

  hr = audioClient->Start();
  if (FAILED(hr)) {
    std::fprintf(stderr, "IAudioClient::Start failed (hr=0x%08lx).\n",
                 static_cast<unsigned long>(hr));
    captureClient->Release();
    audioClient->Release();
    CloseHandle(hSampleEvent);
    CloseHandle(hActivateEvent);
    CloseHandle(hStopEvent);
    if (shouldUninit) CoUninitialize();
    return 1;
  }

  std::vector<float> floatBuffer;
  HANDLE loopHandles[2] = {hSampleEvent, hStopEvent};

  while (true) {
    DWORD wait = WaitForMultipleObjects(2, loopHandles, FALSE, 50);
    if (wait == WAIT_OBJECT_0 + 1) {
      break;
    }

    UINT32 packetFrames = 0;
    while (SUCCEEDED(captureClient->GetNextPacketSize(&packetFrames)) && packetFrames > 0) {
      BYTE* data = nullptr;
      UINT32 numFrames = 0;
      DWORD flags = 0;

      HRESULT hrBuf = captureClient->GetBuffer(&data, &numFrames, &flags, nullptr, nullptr);
      if (FAILED(hrBuf)) {
        break;
      }

      const size_t totalSamples = static_cast<size_t>(numFrames) * kChannels;
      floatBuffer.resize(totalSamples);

      if ((flags & AUDCLNT_BUFFERFLAGS_SILENT) || !data) {
        std::fill(floatBuffer.begin(), floatBuffer.end(), 0.0f);
      } else if (isInt16Fallback) {
        const auto* samples = reinterpret_cast<const int16_t*>(data);
        for (size_t i = 0; i < totalSamples; ++i) {
          floatBuffer[i] = static_cast<float>(samples[i]) / 32768.0f;
        }
      } else {
        std::memcpy(floatBuffer.data(), data, totalSamples * sizeof(float));
      }

      captureClient->ReleaseBuffer(numFrames);

      if (!floatBuffer.empty()) {
        size_t bytesToWrite = floatBuffer.size() * sizeof(float);
        size_t written = std::fwrite(floatBuffer.data(), 1, bytesToWrite, stdout);
        if (written != bytesToWrite) {
          SetEvent(hStopEvent);
          break;
        }
      }
    }
    std::fflush(stdout);
    if (WaitForSingleObject(hStopEvent, 0) == WAIT_OBJECT_0) {
      break;
    }
  }

  audioClient->Stop();
  captureClient->Release();
  audioClient->Release();
  CloseHandle(hSampleEvent);
  CloseHandle(hActivateEvent);
  CloseHandle(hStopEvent);
  if (shouldUninit) CoUninitialize();
  return 0;
}

} // namespace

class LoopbackSession {
 public:
  LoopbackSession(DWORD targetPid, bool includeTree, HANDLE globalStopEvent)
      : m_targetPid(targetPid), m_includeTree(includeTree), m_globalStopEvent(globalStopEvent) {}

  ~LoopbackSession() { stop(); }

  LoopbackSession(const LoopbackSession&) = delete;
  LoopbackSession& operator=(const LoopbackSession&) = delete;

  void start() {
    if (m_started) return;
    m_localStopEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    if (!m_localStopEvent) {
      m_failed.store(true);
      return;
    }
    m_started = true;
    m_thread = std::thread(&LoopbackSession::runLoop, this);
  }

  void stop() {
    if (!m_started) return;
    if (m_localStopEvent) {
      SetEvent(m_localStopEvent);
    }
    if (m_thread.joinable()) {
      m_thread.join();
    }
    if (m_localStopEvent) {
      CloseHandle(m_localStopEvent);
      m_localStopEvent = nullptr;
    }
    m_started = false;
  }

  void drainInto(std::vector<float>& out, size_t maxSamples) {
    std::lock_guard<std::mutex> lock(m_mutex);
    const size_t count = std::min(maxSamples, m_count);
    out.resize(count);
    if (count == 0) return;

    const size_t first = std::min(count, kMaxBufferedSamples - m_readPos);
    std::memcpy(out.data(), m_ring.data() + m_readPos, first * sizeof(float));
    if (count > first) {
      std::memcpy(out.data() + first, m_ring.data(), (count - first) * sizeof(float));
    }
    m_readPos = (m_readPos + count) % kMaxBufferedSamples;
    m_count -= count;
  }

  void drainAll(std::vector<float>& out) {
    std::lock_guard<std::mutex> lock(m_mutex);
    out.resize(m_count);
    if (m_count == 0) return;

    const size_t first = std::min(m_count, kMaxBufferedSamples - m_readPos);
    std::memcpy(out.data(), m_ring.data() + m_readPos, first * sizeof(float));
    if (m_count > first) {
      std::memcpy(out.data() + first, m_ring.data(), (m_count - first) * sizeof(float));
    }
    m_readPos = 0;
    m_writePos = 0;
    m_count = 0;
  }

  bool hasFailed() const { return m_failed.load(); }

 private:
  static constexpr size_t kMaxBufferedSamples = kSampleRate * kChannels / 4; // 250 ms

  void pushSamples(const float* data, size_t count) {
    if (count == 0) return;
    std::lock_guard<std::mutex> lock(m_mutex);

    if (count >= kMaxBufferedSamples) {
      const float* tail = data + (count - kMaxBufferedSamples);
      std::memcpy(m_ring.data(), tail, kMaxBufferedSamples * sizeof(float));
      m_readPos = 0;
      m_writePos = 0;
      m_count = kMaxBufferedSamples;
      return;
    }

    const size_t overflow = (m_count + count > kMaxBufferedSamples)
                                ? (m_count + count - kMaxBufferedSamples)
                                : 0;
    if (overflow > 0) {
      m_readPos = (m_readPos + overflow) % kMaxBufferedSamples;
      m_count -= overflow;
    }

    const size_t first = std::min(count, kMaxBufferedSamples - m_writePos);
    std::memcpy(m_ring.data() + m_writePos, data, first * sizeof(float));
    if (count > first) {
      std::memcpy(m_ring.data(), data + first, (count - first) * sizeof(float));
    }
    m_writePos = (m_writePos + count) % kMaxBufferedSamples;
    m_count += count;
  }

  void runLoop() {
    HRESULT hrCo = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
    bool shouldUninit = SUCCEEDED(hrCo);

    HANDLE hActivateEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
    HANDLE hSampleEvent = CreateEventW(nullptr, FALSE, FALSE, nullptr);
    if (!hActivateEvent || !hSampleEvent) {
      if (hActivateEvent) CloseHandle(hActivateEvent);
      if (hSampleEvent) CloseHandle(hSampleEvent);
      if (shouldUninit) CoUninitialize();
      m_failed.store(true);
      return;
    }

    AUDIOCLIENT_ACTIVATION_PARAMS activationParams{};
    activationParams.ActivationType = AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK;
    activationParams.ProcessLoopbackParams.TargetProcessId = m_targetPid;
    activationParams.ProcessLoopbackParams.ProcessLoopbackMode =
        m_includeTree ? PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE
                      : PROCESS_LOOPBACK_MODE_EXCLUDE_TARGET_PROCESS_TREE;

    PROPVARIANT activateProp{};
    activateProp.vt = VT_BLOB;
    activateProp.blob.cbSize = sizeof(activationParams);
    activateProp.blob.pBlobData = reinterpret_cast<BYTE*>(&activationParams);

    auto* handler = new ProcessLoopbackActivationHandler(hActivateEvent);
    IActivateAudioInterfaceAsyncOperation* asyncOp = nullptr;

    HRESULT hr = ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK,
                                             __uuidof(IAudioClient), &activateProp, handler,
                                             &asyncOp);
    if (FAILED(hr)) {
      handler->Release();
      CloseHandle(hSampleEvent);
      CloseHandle(hActivateEvent);
      if (shouldUninit) CoUninitialize();
      m_failed.store(true);
      return;
    }

    HANDLE activateWaitHandles[3] = {hActivateEvent, m_localStopEvent, m_globalStopEvent};
    DWORD waitRes = WaitForMultipleObjects(3, activateWaitHandles, FALSE, 10000);
    if (asyncOp) {
      asyncOp->Release();
      asyncOp = nullptr;
    }

    if (waitRes != WAIT_OBJECT_0) {
      handler->Release();
      CloseHandle(hSampleEvent);
      CloseHandle(hActivateEvent);
      if (shouldUninit) CoUninitialize();
      if (waitRes == WAIT_TIMEOUT) {
        m_failed.store(true);
      }
      return;
    }

    IAudioClient* audioClient = handler->detachAudioClient();
    HRESULT activateHr = handler->activateHr();
    handler->Release();

    if (!audioClient || FAILED(activateHr)) {
      if (audioClient) audioClient->Release();
      CloseHandle(hSampleEvent);
      CloseHandle(hActivateEvent);
      if (shouldUninit) CoUninitialize();
      m_failed.store(true);
      return;
    }

    WAVEFORMATEX floatFormat{};
    floatFormat.wFormatTag = WAVE_FORMAT_IEEE_FLOAT;
    floatFormat.nChannels = kChannels;
    floatFormat.nSamplesPerSec = kSampleRate;
    floatFormat.wBitsPerSample = 32;
    floatFormat.nBlockAlign = (kChannels * 32) / 8;
    floatFormat.nAvgBytesPerSec = kSampleRate * floatFormat.nBlockAlign;
    floatFormat.cbSize = 0;

    WAVEFORMATEX pcm16Format{};
    pcm16Format.wFormatTag = WAVE_FORMAT_PCM;
    pcm16Format.nChannels = kChannels;
    pcm16Format.nSamplesPerSec = kSampleRate;
    pcm16Format.wBitsPerSample = 16;
    pcm16Format.nBlockAlign = (kChannels * 16) / 8;
    pcm16Format.nAvgBytesPerSec = kSampleRate * pcm16Format.nBlockAlign;
    pcm16Format.cbSize = 0;

    const REFERENCE_TIME bufferDuration = 200000; // 20 ms
    bool isInt16Fallback = false;

    DWORD baseFlags = AUDCLNT_STREAMFLAGS_LOOPBACK | AUDCLNT_STREAMFLAGS_EVENTCALLBACK;
    DWORD convertFlags =
        baseFlags | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

    hr = audioClient->Initialize(AUDCLNT_SHAREMODE_SHARED, baseFlags, bufferDuration, 0,
                                 &floatFormat, nullptr);
    if (FAILED(hr)) {
      hr = audioClient->Initialize(AUDCLNT_SHAREMODE_SHARED, convertFlags, bufferDuration, 0,
                                   &floatFormat, nullptr);
    }
    if (FAILED(hr)) {
      hr = audioClient->Initialize(AUDCLNT_SHAREMODE_SHARED, convertFlags, bufferDuration, 0,
                                   &pcm16Format, nullptr);
      isInt16Fallback = SUCCEEDED(hr);
    }

    if (FAILED(hr) || FAILED(audioClient->SetEventHandle(hSampleEvent))) {
      audioClient->Release();
      CloseHandle(hSampleEvent);
      CloseHandle(hActivateEvent);
      if (shouldUninit) CoUninitialize();
      m_failed.store(true);
      return;
    }

    IAudioCaptureClient* captureClient = nullptr;
    hr = audioClient->GetService(__uuidof(IAudioCaptureClient),
                                 reinterpret_cast<void**>(&captureClient));
    if (FAILED(hr) || !captureClient) {
      audioClient->Release();
      CloseHandle(hSampleEvent);
      CloseHandle(hActivateEvent);
      if (shouldUninit) CoUninitialize();
      m_failed.store(true);
      return;
    }

    if (FAILED(audioClient->Start())) {
      captureClient->Release();
      audioClient->Release();
      CloseHandle(hSampleEvent);
      CloseHandle(hActivateEvent);
      if (shouldUninit) CoUninitialize();
      m_failed.store(true);
      return;
    }

    std::vector<float> tempBuffer;
    HANDLE loopHandles[3] = {hSampleEvent, m_localStopEvent, m_globalStopEvent};

    while (true) {
      DWORD wait = WaitForMultipleObjects(3, loopHandles, FALSE, 50);
      if (wait == WAIT_OBJECT_0 + 1 || wait == WAIT_OBJECT_0 + 2) {
        break;
      }

      UINT32 packetFrames = 0;
      while (SUCCEEDED(captureClient->GetNextPacketSize(&packetFrames)) && packetFrames > 0) {
        BYTE* data = nullptr;
        UINT32 numFrames = 0;
        DWORD flags = 0;
        HRESULT hrBuf = captureClient->GetBuffer(&data, &numFrames, &flags, nullptr, nullptr);
        if (FAILED(hrBuf)) {
          break;
        }

        const size_t totalSamples = static_cast<size_t>(numFrames) * kChannels;
        tempBuffer.resize(totalSamples);

        if ((flags & AUDCLNT_BUFFERFLAGS_SILENT) || !data) {
          std::fill(tempBuffer.begin(), tempBuffer.end(), 0.0f);
        } else if (isInt16Fallback) {
          const auto* samples = reinterpret_cast<const int16_t*>(data);
          for (size_t i = 0; i < totalSamples; ++i) {
            tempBuffer[i] = static_cast<float>(samples[i]) / 32768.0f;
          }
        } else {
          std::memcpy(tempBuffer.data(), data, totalSamples * sizeof(float));
        }

        captureClient->ReleaseBuffer(numFrames);
        pushSamples(tempBuffer.data(), totalSamples);
      }

      if (WaitForSingleObject(m_localStopEvent, 0) == WAIT_OBJECT_0 ||
          WaitForSingleObject(m_globalStopEvent, 0) == WAIT_OBJECT_0) {
        break;
      }
    }

    audioClient->Stop();
    captureClient->Release();
    audioClient->Release();
    CloseHandle(hSampleEvent);
    CloseHandle(hActivateEvent);
    if (shouldUninit) CoUninitialize();
  }

  DWORD m_targetPid;
  bool m_includeTree;
  HANDLE m_globalStopEvent;
  HANDLE m_localStopEvent = nullptr;
  bool m_started = false;
  std::atomic<bool> m_failed{false};
  std::thread m_thread;
  std::mutex m_mutex;
  std::vector<float> m_ring = std::vector<float>(kMaxBufferedSamples, 0.0f);
  size_t m_readPos = 0;
  size_t m_writePos = 0;
  size_t m_count = 0;
};

int runSelectiveSystemCapture(DWORD selfPid, const std::vector<std::string>& excludedTokens) {
  if (_setmode(_fileno(stdout), _O_BINARY) == -1) {
    std::fprintf(stderr, "Failed to switch stdout to binary mode.\n");
    return 1;
  }

  HANDLE hStopEvent = CreateEventW(nullptr, TRUE, FALSE, nullptr);
  if (!hStopEvent) {
    std::fprintf(stderr, "Failed to create stop event.\n");
    return 1;
  }

  g_stopEvent = hStopEvent;
  SetConsoleCtrlHandler(consoleCtrlHandler, TRUE);

  std::thread stdinWatcher([hStopEvent]() {
    char buf[64];
    while (std::fread(buf, 1, sizeof(buf), stdin) > 0) {
      // Drain until EOF
    }
    SetEvent(hStopEvent);
  });
  stdinWatcher.detach();

  HRESULT hrCo = CoInitializeEx(nullptr, COINIT_MULTITHREADED);
  bool shouldUninit = SUCCEEDED(hrCo);

  constexpr size_t kChunkFrames = 960; // 20 ms at 48 kHz
  constexpr size_t kChunkSamples = kChunkFrames * kChannels;

  std::unique_ptr<LoopbackSession> fastPathSession;
  std::map<DWORD, std::unique_ptr<LoopbackSession>> perAppSessions;
  std::map<DWORD, std::chrono::steady_clock::time_point> failedCooldowns;
  bool mixerMode = false;

  auto lastTopologyCheck = std::chrono::steady_clock::now() - std::chrono::seconds(3);
  auto nextTick = std::chrono::steady_clock::now();
  std::vector<float> mixBuffer(kChunkSamples, 0.0f);
  std::vector<float> drainBuffer;

  while (WaitForSingleObject(hStopEvent, 0) != WAIT_OBJECT_0) {
    auto now = std::chrono::steady_clock::now();
    if (now - lastTopologyCheck >= std::chrono::milliseconds(2000)) {
      lastTopologyCheck = now;
      ProcessSnapshotMap snapMap = buildProcessSnapshotMap();
      bool thirdPartyExcludedRunning =
          hasAnyThirdPartyExcludedProcessRunningSnap(selfPid, excludedTokens, snapMap);

      if (thirdPartyExcludedRunning && !mixerMode) {
        if (fastPathSession) {
          fastPathSession->stop();
          fastPathSession.reset();
        }
        mixerMode = true;
      }

      if (!mixerMode) {
        if (!fastPathSession) {
          fastPathSession = std::make_unique<LoopbackSession>(selfPid, false, hStopEvent);
          fastPathSession->start();
        }
      } else {
        std::set<DWORD> desiredRootPids;
        for (DWORD audioPid : listActiveAudioSessionPidsNoCoInit()) {
          if (isProcessOrAncestorExcludedSnap(audioPid, selfPid, excludedTokens, snapMap)) {
            continue;
          }
          DWORD rootPid = resolveRootAudioPidSnap(audioPid, snapMap);
          if (rootPid == 0 ||
              isProcessOrAncestorExcludedSnap(rootPid, selfPid, excludedTokens, snapMap)) {
            continue;
          }
          desiredRootPids.insert(rootPid);
        }

        for (auto it = perAppSessions.begin(); it != perAppSessions.end();) {
          if (desiredRootPids.find(it->first) == desiredRootPids.end() || it->second->hasFailed()) {
            if (it->second->hasFailed()) {
              failedCooldowns[it->first] = now + std::chrono::seconds(5);
            }
            it->second->stop();
            it = perAppSessions.erase(it);
          } else {
            ++it;
          }
        }

        for (DWORD rootPid : desiredRootPids) {
          if (perAppSessions.find(rootPid) != perAppSessions.end()) continue;
          auto cdIt = failedCooldowns.find(rootPid);
          if (cdIt != failedCooldowns.end() && now < cdIt->second) {
            continue;
          }
          auto session = std::make_unique<LoopbackSession>(rootPid, true, hStopEvent);
          session->start();
          perAppSessions.emplace(rootPid, std::move(session));
        }
      }
    }

    if (!mixerMode && fastPathSession) {
      fastPathSession->drainAll(drainBuffer);
      if (!drainBuffer.empty()) {
        size_t bytesToWrite = drainBuffer.size() * sizeof(float);
        if (std::fwrite(drainBuffer.data(), 1, bytesToWrite, stdout) != bytesToWrite) {
          SetEvent(hStopEvent);
          break;
        }
        std::fflush(stdout);
      }
      WaitForSingleObject(hStopEvent, 20);
      continue;
    }

    std::fill(mixBuffer.begin(), mixBuffer.end(), 0.0f);
    for (auto& kv : perAppSessions) {
      kv.second->drainInto(drainBuffer, kChunkSamples);
      const size_t n = std::min(kChunkSamples, drainBuffer.size());
      for (size_t i = 0; i < n; ++i) {
        mixBuffer[i] += drainBuffer[i];
      }
    }
    for (float& sample : mixBuffer) {
      sample = std::clamp(sample, -1.0f, 1.0f);
    }

    size_t bytesToWrite = mixBuffer.size() * sizeof(float);
    if (std::fwrite(mixBuffer.data(), 1, bytesToWrite, stdout) != bytesToWrite) {
      SetEvent(hStopEvent);
      break;
    }
    std::fflush(stdout);

    nextTick += std::chrono::milliseconds(20);
    auto afterWrite = std::chrono::steady_clock::now();
    if (nextTick > afterWrite) {
      auto waitMs = std::chrono::duration_cast<std::chrono::milliseconds>(nextTick - afterWrite).count();
      if (waitMs > 0) {
        WaitForSingleObject(hStopEvent, static_cast<DWORD>(waitMs));
      }
    } else if (afterWrite - nextTick > std::chrono::milliseconds(60)) {
      nextTick = afterWrite;
    }
  }

  if (fastPathSession) {
    fastPathSession->stop();
    fastPathSession.reset();
  }
  for (auto& kv : perAppSessions) {
    kv.second->stop();
  }
  perAppSessions.clear();

  CloseHandle(hStopEvent);
  if (shouldUninit) {
    CoUninitialize();
  }
  return 0;
}

int main(int argc, char* argv[]) {
  if (argc < 2) {
    std::fprintf(stderr, "Usage: win-audio-capture (--list [--exclude-pid PID] [--exclude-app TOKEN]... | --capture-pid PID | --capture-hwnd HWND | --capture-exclude-pid PID [--exclude-app TOKEN]...)\n");
    return 2;
  }

  std::vector<std::string> excludedTokens;
  for (int i = 2; i + 1 < argc; ++i) {
    if (std::string(argv[i]) == "--exclude-app") {
      excludedTokens.emplace_back(argv[i + 1]);
    }
  }

  std::string mode = argv[1];
  if (mode == "--list") {
    DWORD excludePid = 0;
    for (int i = 2; i + 1 < argc; ++i) {
      if (std::string(argv[i]) == "--exclude-pid") {
        excludePid = static_cast<DWORD>(std::strtoul(argv[i + 1], nullptr, 10));
      }
    }
    return runListCommand(excludePid, excludedTokens);
  }

  if (mode == "--capture-pid" && argc >= 3) {
    DWORD pid = static_cast<DWORD>(std::strtoul(argv[2], nullptr, 10));
    return runCaptureCommand(pid, true);
  }

  if (mode == "--capture-hwnd" && argc >= 3) {
    uintptr_t hwndVal = static_cast<uintptr_t>(std::strtoull(argv[2], nullptr, 10));
    HWND hwnd = reinterpret_cast<HWND>(hwndVal);
    DWORD pid = resolveWindowPid(hwnd);
    if (pid == 0) {
      std::fprintf(stderr, "Could not resolve process ID for HWND %s.\n", argv[2]);
      return 2;
    }
    return runCaptureCommand(pid, true);
  }

  if (mode == "--capture-exclude-pid" && argc >= 3) {
    DWORD pid = static_cast<DWORD>(std::strtoul(argv[2], nullptr, 10));
    if (!excludedTokens.empty()) {
      return runSelectiveSystemCapture(pid, excludedTokens);
    }
    return runCaptureCommand(pid, false);
  }

  std::fprintf(stderr, "Unknown arguments.\n");
  return 2;
}
