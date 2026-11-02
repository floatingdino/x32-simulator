// driversim_equiv - runs a ring script through the real driver code (driver/src/ShmLink.cpp)
// for crates/x32-shm/tests/driversim_equiv.rs, which runs the same script through the Rust
// port (x32_shm::sim::DriverSim) and compares every input sample and the driver's counters
// (X069). The daemon side is played by hand (header and ring pokes), so the run is
// deterministic: no second process, no timing.
//
//   driversim_equiv <shm-name> <script> <out.f32> <out-stats.txt>
//
// Script: one op per line (see driversim_equiv.rs for the meaning):
//   B rate | H alive pid | D wt | N | Q seed | W t frames channels seed | R t frames channels
#include "ShmLink.hpp"

#include <mach/mach_time.h>
#include <sys/mman.h>

#include <algorithm>
#include <cstdio>
#include <cstring>
#include <fstream>
#include <sstream>
#include <string>
#include <vector>

namespace {

float Val(int64_t seed, int64_t c, int64_t s)
{
    int64_t x = (s * 7 + c * 131 + seed * 389) % 1000;
    if (x < 0) {
        x += 1000;
    }
    return static_cast<float>(x) / 1000.0f - 0.5f;
}

} // namespace

int main(int argc, char** argv)
{
    if (argc != 5) {
        std::fprintf(stderr, "usage: driversim_equiv <shm-name> <script> <out.f32> <stats>\n");
        return 2;
    }
    const char* name = argv[1];
    shm_unlink(name);
    x32sim::ShmLink link;
    if (!link.Open(48000, name, X32_SHM_DEFAULT_INPUT_DELAY_FRAMES) || !link.IsShared()) {
        std::fprintf(stderr, "open failed: %s\n", link.LastError().c_str());
        shm_unlink(name);
        return 2;
    }
    x32_shm_header* h = link.Header();
    void* base = h;
    float* from = x32_shm_ring(base, X32_SHM_HEADER_BYTES + X32_SHM_RING_BYTES);
    const int64_t delay = h->input_delay_frames;

    std::ifstream script(argv[2]);
    FILE* out = std::fopen(argv[3], "wb");
    FILE* stats = std::fopen(argv[4], "w");
    if (!script || !out || !stats) {
        std::fprintf(stderr, "cannot open files\n");
        shm_unlink(name);
        return 2;
    }
    bool alive = false;
    std::vector<float> buf;
    std::string line;
    while (std::getline(script, line)) {
        std::istringstream in(line);
        char op = 0;
        in >> op;
        switch (op) {
        case 'B': {
            uint32_t rate = 0;
            in >> rate;
            link.BeginEpoch(rate);
            break;
        }
        case 'H': {
            int a = 0;
            uint64_t pid = 0;
            in >> a >> pid;
            alive = a != 0;
            X32_STORE_REL(&h->daemon_pid, pid);
            X32_STORE_REL(&h->daemon_heartbeat, alive ? mach_absolute_time() : uint64_t{0});
            break;
        }
        case 'D': {
            int64_t wt = 0;
            in >> wt;
            X32_STORE_REL(&h->from_daemon.write_time, wt);
            X32_STORE_REL(&h->from_daemon.epoch, X32_LOAD_ACQ(&h->io_epoch));
            break;
        }
        case 'N': { // the daemon publishes the next epoch ahead at write position 0 (StopIO)
            X32_STORE_REL(&h->from_daemon.write_time, int64_t{0});
            X32_STORE_REL(&h->from_daemon.epoch, X32_LOAD_ACQ(&h->io_epoch) + 1u);
            break;
        }
        case 'Q': {
            int64_t seed = 0;
            in >> seed;
            const int64_t w = X32_LOAD_ACQ(&h->to_daemon.write_time);
            const int64_t it = X32_LOAD_ACQ(&h->input_time);
            const int64_t nf = X32_LOAD_RLX(&h->input_frames);
            const int64_t target = it > w ? std::max(w, it - delay + 2 * nf) : w;
            const int64_t dwt = X32_LOAD_ACQ(&h->from_daemon.write_time);
            const int64_t lo = std::max<int64_t>(dwt, target - X32_SHM_RING_FRAMES);
            for (int64_t s = lo; s < target; s++) {
                const uint32_t i = x32_shm_ring_index(s, X32_SHM_RING_FRAMES);
                for (int64_t c = 0; c < X32_SHM_CHANNELS; c++) {
                    from[c * X32_SHM_RING_FRAMES + i] = Val(seed, c, s);
                }
            }
            if (target > dwt) {
                X32_STORE_REL(&h->from_daemon.write_time, target);
            }
            break;
        }
        case 'W': {
            int64_t t = 0, seed = 0;
            uint32_t frames = 0, channels = 0;
            in >> t >> frames >> channels >> seed;
            buf.assign(static_cast<size_t>(frames) * channels, 0.0f);
            for (uint32_t f = 0; f < frames; f++) {
                for (uint32_t c = 0; c < channels; c++) {
                    buf[static_cast<size_t>(f) * channels + c] = Val(seed, c, t + f);
                }
            }
            link.WriteOutput(t, buf.data(), frames, channels);
            break;
        }
        case 'R': {
            int64_t t = 0;
            uint32_t frames = 0, channels = 0;
            in >> t >> frames >> channels;
            if (alive) {
                X32_STORE_REL(&h->daemon_heartbeat, mach_absolute_time());
            }
            buf.assign(static_cast<size_t>(frames) * channels, 0.0f);
            link.ReadInput(t, buf.data(), frames, channels);
            std::fwrite(buf.data(), sizeof(float), buf.size(), out);
            const auto st = link.GetStats();
            std::fprintf(stats, "%u %u %llu %llu %llu %llu %llu %lld\n",
                X32_LOAD_RLX(&h->from_daemon.underruns), X32_LOAD_RLX(&h->loopback_active),
                static_cast<unsigned long long>(st.toFallback),
                static_cast<unsigned long long>(st.toDaemon),
                static_cast<unsigned long long>(st.underrunBlocks),
                static_cast<unsigned long long>(st.resyncs),
                static_cast<unsigned long long>(st.gapFills), static_cast<long long>(st.minSlack));
            break;
        }
        default:
            break;
        }
    }
    std::fclose(out);
    std::fclose(stats);
    link.Close();
    shm_unlink(name);
    return 0;
}
