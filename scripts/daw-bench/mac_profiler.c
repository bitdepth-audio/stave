/*
 * mac_profiler.c — Apple Silicon / macOS process & per-thread performance sampler.
 *
 * Uses kernel libproc (PROC_PIDTASKINFO, PROC_PIDLISTTHREADS, PROC_PIDTHREADINFO)
 * and proc_pid_rusage (rusage_info_v4) to measure ANY DAW process identically:
 *   - Total CPU% (mean, p95, max)
 *   - Real-time audio threads CPU% (sum & hottest single RT thread)
 *   - Main/UI thread CPU%
 *   - Background/other threads CPU%
 *   - Physical memory footprint (Activity Monitor "Memory") & RSS
 *   - Thread count, context switches/s, page faults/s, idle & interrupt wakeups/s
 *   - Top individual threads with name, priority, policy, CPU%
 *
 * Build: clang -O2 -Wall -Wextra -o mac_profiler mac_profiler.c
 * Usage: mac_profiler <pid> <duration_sec> [interval_ms]
 */

#include <libproc.h>
#include <mach/mach_time.h>
#include <mach/policy.h>
#include <stdint.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <sys/proc_info.h>
#include <sys/resource.h>
#include <unistd.h>

#define MAX_THREADS 512
#define MAX_SAMPLES 2048

typedef struct {
    uint64_t tid;
    uint64_t cpu_ns;
    int32_t priority;
    int32_t max_priority;
    int32_t policy;
    char name[MAXTHREADNAMESIZE];
} ThreadSnap;

typedef struct {
    uint64_t tid;
    uint64_t delta_ns;
    int32_t priority;
    int32_t max_priority;
    int32_t policy;
    char name[MAXTHREADNAMESIZE];
} ThreadDelta;

static mach_timebase_info_data_t g_tb;

static uint64_t ticks_to_ns(uint64_t ticks) {
    return (ticks * g_tb.numer) / g_tb.denom;
}

static uint64_t now_ns(void) {
    return ticks_to_ns(mach_absolute_time());
}

static int is_rt_thread(const ThreadDelta *t) {
    /*
     * macOS CoreAudio IO threads, Ableton AudioCalc threads, and Bloom
     * bitdepth-worker threads run with real-time priority (>= 60, typically 97)
     * or POLICY_FIFO/RR — excluding CVDisplayLink (video refresh, pri 54)
     * and MainThread (pri 47, POLICY_TIMESHARE).
     */
    if (strstr(t->name, "CVDisplayLink") || strcmp(t->name, "main") == 0 ||
        strcmp(t->name, "MainThread") == 0) {
        return 0;
    }
    if (t->priority >= 60 || t->max_priority >= 60) return 1;
    if ((t->policy == POLICY_FIFO || t->policy == POLICY_RR) && t->priority >= 55) return 1;
    if (strstr(t->name, "IOThread") || strstr(t->name, "AudioCalc") ||
        strstr(t->name, "bitdepth-worker")) {
        return 1;
    }
    return 0;
}

static int cmp_double(const void *a, const void *b) {
    double da = *(const double *)a, db = *(const double *)b;
    return (da > db) - (da < db);
}

static int cmp_thread_desc(const void *a, const void *b) {
    const ThreadDelta *ta = (const ThreadDelta *)a;
    const ThreadDelta *tb = (const ThreadDelta *)b;
    if (tb->delta_ns > ta->delta_ns) return 1;
    if (tb->delta_ns < ta->delta_ns) return -1;
    return 0;
}

static int snapshot_threads(pid_t pid, ThreadSnap *out, int cap) {
    uint64_t tids[MAX_THREADS];
    int bytes = proc_pidinfo(pid, PROC_PIDLISTTHREADS, 0, tids, sizeof(tids));
    if (bytes <= 0) return 0;
    int n = bytes / (int)sizeof(uint64_t);
    if (n > cap) n = cap;

    int count = 0;
    for (int i = 0; i < n; i++) {
        struct proc_threadinfo ti;
        int r = proc_pidinfo(pid, PROC_PIDTHREADINFO, tids[i], &ti, sizeof(ti));
        if (r <= 0) continue;
        ThreadSnap *s = &out[count++];
        s->tid = tids[i];
        s->cpu_ns = ti.pth_user_time + ti.pth_system_time;
        s->priority = ti.pth_curpri;
        s->max_priority = ti.pth_priority;
        s->policy = ti.pth_policy;
        strncpy(s->name, ti.pth_name, MAXTHREADNAMESIZE - 1);
        s->name[MAXTHREADNAMESIZE - 1] = '\0';
    }
    return count;
}

static void json_escape(const char *s, char *out, size_t cap) {
    size_t j = 0;
    for (size_t i = 0; s[i] && j + 2 < cap; i++) {
        unsigned char c = (unsigned char)s[i];
        if (c == '"' || c == '\\') {
            out[j++] = '\\';
            out[j++] = (char)c;
        } else if (c >= 0x20 && c < 0x7f) {
            out[j++] = (char)c;
        }
    }
    out[j] = '\0';
}

int main(int argc, char **argv) {
    if (argc < 3) {
        fprintf(stderr, "usage: %s <pid> <duration_sec> [interval_ms]\n", argv[0]);
        return 2;
    }
    mach_timebase_info(&g_tb);

    pid_t pid = (pid_t)atoi(argv[1]);
    double duration_s = atof(argv[2]);
    int interval_ms = (argc >= 4) ? atoi(argv[3]) : 250;
    if (interval_ms < 50) interval_ms = 50;

    struct proc_taskinfo ti0;
    if (proc_pidinfo(pid, PROC_PIDTASKINFO, 0, &ti0, sizeof(ti0)) <= 0) {
        fprintf(stderr, "error: cannot inspect pid %d\n", pid);
        return 1;
    }
    struct rusage_info_v4 ru0;
    memset(&ru0, 0, sizeof(ru0));
    int has_ru0 = (proc_pid_rusage(pid, RUSAGE_INFO_V4, (rusage_info_t *)&ru0) == 0);

    ThreadSnap th0[MAX_THREADS];
    int n_th0 = snapshot_threads(pid, th0, MAX_THREADS);
    uint64_t main_tid = (n_th0 > 0) ? th0[0].tid : 0;

    uint64_t t_start = now_ns();
    uint64_t t_prev = t_start;
    uint64_t cpu_prev = ticks_to_ns(ti0.pti_total_user + ti0.pti_total_system);

    double cpu_samples[MAX_SAMPLES];
    int n_samples = 0;
    uint64_t max_phys = has_ru0 ? ru0.ri_phys_footprint : 0;
    uint64_t max_rss = ti0.pti_resident_size;

    while (1) {
        uint64_t elapsed_ns = now_ns() - t_start;
        if ((double)elapsed_ns / 1e9 >= duration_s) break;

        usleep((useconds_t)(interval_ms * 1000));

        struct proc_taskinfo ti;
        if (proc_pidinfo(pid, PROC_PIDTASKINFO, 0, &ti, sizeof(ti)) <= 0) {
            fprintf(stderr, "error: pid %d exited during sampling\n", pid);
            return 1;
        }
        uint64_t t_now = now_ns();
        uint64_t cpu_now = ticks_to_ns(ti.pti_total_user + ti.pti_total_system);
        double dt = (double)(t_now - t_prev);
        if (dt > 0 && n_samples < MAX_SAMPLES) {
            double pct = (double)(cpu_now - cpu_prev) / dt * 100.0;
            cpu_samples[n_samples++] = pct;
        }
        t_prev = t_now;
        cpu_prev = cpu_now;

        if (ti.pti_resident_size > max_rss) max_rss = ti.pti_resident_size;
        struct rusage_info_v4 ru;
        if (proc_pid_rusage(pid, RUSAGE_INFO_V4, (rusage_info_t *)&ru) == 0) {
            if (ru.ri_phys_footprint > max_phys) max_phys = ru.ri_phys_footprint;
        }
    }

    uint64_t t_end = now_ns();
    struct proc_taskinfo ti1;
    if (proc_pidinfo(pid, PROC_PIDTASKINFO, 0, &ti1, sizeof(ti1)) <= 0) {
        fprintf(stderr, "error: pid %d exited before final snapshot\n", pid);
        return 1;
    }
    struct rusage_info_v4 ru1;
    memset(&ru1, 0, sizeof(ru1));
    int has_ru1 = (proc_pid_rusage(pid, RUSAGE_INFO_V4, (rusage_info_t *)&ru1) == 0);

    ThreadSnap th1[MAX_THREADS];
    int n_th1 = snapshot_threads(pid, th1, MAX_THREADS);

    double wall_s = (double)(t_end - t_start) / 1e9;
    double wall_ns = (double)(t_end - t_start);

    uint64_t total_cpu0 = ticks_to_ns(ti0.pti_total_user + ti0.pti_total_system);
    uint64_t total_cpu1 = ticks_to_ns(ti1.pti_total_user + ti1.pti_total_system);
    uint64_t user_cpu0 = ticks_to_ns(ti0.pti_total_user);
    uint64_t user_cpu1 = ticks_to_ns(ti1.pti_total_user);
    uint64_t sys_cpu0 = ticks_to_ns(ti0.pti_total_system);
    uint64_t sys_cpu1 = ticks_to_ns(ti1.pti_total_system);

    double mean_cpu_pct = (double)(total_cpu1 - total_cpu0) / wall_ns * 100.0;
    double user_cpu_pct = (double)(user_cpu1 - user_cpu0) / wall_ns * 100.0;
    double sys_cpu_pct = (double)(sys_cpu1 - sys_cpu0) / wall_ns * 100.0;

    double p95_cpu_pct = mean_cpu_pct, max_cpu_pct = mean_cpu_pct;
    if (n_samples > 0) {
        qsort(cpu_samples, (size_t)n_samples, sizeof(double), cmp_double);
        int p95_idx = (int)((n_samples - 1) * 0.95);
        p95_cpu_pct = cpu_samples[p95_idx];
        max_cpu_pct = cpu_samples[n_samples - 1];
    }

    /* Per-thread deltas */
    ThreadDelta deltas[MAX_THREADS];
    int n_deltas = 0;
    double rt_cpu_pct = 0.0;
    double rt_max_thread_pct = 0.0;
    int rt_active_threads = 0;
    double main_cpu_pct = 0.0;
    double other_cpu_pct = 0.0;

    for (int i = 0; i < n_th1; i++) {
        uint64_t prev_ns = 0;
        for (int j = 0; j < n_th0; j++) {
            if (th0[j].tid == th1[i].tid) {
                prev_ns = th0[j].cpu_ns;
                break;
            }
        }
        uint64_t d = (th1[i].cpu_ns >= prev_ns) ? (th1[i].cpu_ns - prev_ns) : 0;
        ThreadDelta *td = &deltas[n_deltas++];
        td->tid = th1[i].tid;
        td->delta_ns = d;
        td->priority = th1[i].priority;
        td->max_priority = th1[i].max_priority;
        td->policy = th1[i].policy;
        strncpy(td->name, th1[i].name, MAXTHREADNAMESIZE);

        double pct = (double)d / wall_ns * 100.0;
        if (th1[i].tid == main_tid && !is_rt_thread(td)) {
            main_cpu_pct += pct;
        } else if (is_rt_thread(td)) {
            rt_cpu_pct += pct;
            if (pct > rt_max_thread_pct) rt_max_thread_pct = pct;
            if (pct >= 0.5) rt_active_threads++;
        } else {
            other_cpu_pct += pct;
        }
    }

    qsort(deltas, (size_t)n_deltas, sizeof(ThreadDelta), cmp_thread_desc);

    double csw_s = (double)(ti1.pti_csw - ti0.pti_csw) / wall_s;
    double faults_s = (double)(ti1.pti_faults - ti0.pti_faults) / wall_s;
    double pkg_wkups_s = (has_ru0 && has_ru1)
        ? (double)(ru1.ri_pkg_idle_wkups - ru0.ri_pkg_idle_wkups) / wall_s : 0.0;
    double intr_wkups_s = (has_ru0 && has_ru1)
        ? (double)(ru1.ri_interrupt_wkups - ru0.ri_interrupt_wkups) / wall_s : 0.0;

    printf("{\n");
    printf("  \"pid\": %d,\n", pid);
    printf("  \"wall_s\": %.3f,\n", wall_s);
    printf("  \"cpu_mean_pct\": %.2f,\n", mean_cpu_pct);
    printf("  \"cpu_user_pct\": %.2f,\n", user_cpu_pct);
    printf("  \"cpu_sys_pct\": %.2f,\n", sys_cpu_pct);
    printf("  \"cpu_p95_pct\": %.2f,\n", p95_cpu_pct);
    printf("  \"cpu_max_pct\": %.2f,\n", max_cpu_pct);
    printf("  \"rt_audio_cpu_pct\": %.2f,\n", rt_cpu_pct);
    printf("  \"rt_max_thread_pct\": %.2f,\n", rt_max_thread_pct);
    printf("  \"rt_active_threads\": %d,\n", rt_active_threads);
    printf("  \"main_ui_cpu_pct\": %.2f,\n", main_cpu_pct);
    printf("  \"other_cpu_pct\": %.2f,\n", other_cpu_pct);
    printf("  \"phys_footprint_mb\": %.1f,\n", (double)max_phys / (1024.0 * 1024.0));
    printf("  \"rss_mb\": %.1f,\n", (double)max_rss / (1024.0 * 1024.0));
    printf("  \"thread_count\": %d,\n", ti1.pti_threadnum);
    printf("  \"csw_per_sec\": %.1f,\n", csw_s);
    printf("  \"faults_per_sec\": %.1f,\n", faults_s);
    printf("  \"pkg_idle_wkups_per_sec\": %.1f,\n", pkg_wkups_s);
    printf("  \"interrupt_wkups_per_sec\": %.1f,\n", intr_wkups_s);
    printf("  \"top_threads\": [\n");
    int top_n = n_deltas < 10 ? n_deltas : 10;
    for (int i = 0; i < top_n; i++) {
        char esc[MAXTHREADNAMESIZE * 2];
        json_escape(deltas[i].name, esc, sizeof(esc));
        double pct = (double)deltas[i].delta_ns / wall_ns * 100.0;
        printf("    {\"tid\": %llu, \"name\": \"%s\", \"cpu_pct\": %.2f, \"pri\": %d, \"max_pri\": %d, \"policy\": %d, \"is_rt\": %s}%s\n",
               (unsigned long long)deltas[i].tid,
               esc,
               pct,
               deltas[i].priority,
               deltas[i].max_priority,
               deltas[i].policy,
               is_rt_thread(&deltas[i]) ? "true" : "false",
               (i + 1 < top_n) ? "," : "");
    }
    printf("  ]\n");
    printf("}\n");
    return 0;
}
