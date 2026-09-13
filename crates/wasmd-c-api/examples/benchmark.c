/* Real dynamically linked C consumer. Checks and loop overhead are INCLUDED. */
#define _POSIX_C_SOURCE 200809L
#include "wasmd.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#ifdef _WIN32
#include <windows.h>
static double now_ns(void) {
    LARGE_INTEGER count, frequency;
    if (!QueryPerformanceFrequency(&frequency) || !QueryPerformanceCounter(&count)) exit(2);
    return (double)count.QuadPart * 1e9 / (double)frequency.QuadPart;
}
#else
#include <time.h>
static double now_ns(void) {
    struct timespec time;
    if (clock_gettime(CLOCK_MONOTONIC, &time)) exit(2);
    return (double)time.tv_sec * 1e9 + (double)time.tv_nsec;
}
#endif
static void check(wasmd_status_t status) {
    if (status != WASMD_OK) { fprintf(stderr, "C benchmark status=%u\n", (unsigned)status); exit(3); }
}
static void require(int condition) { if (!condition) { fputs("C benchmark result mismatch\n", stderr); exit(4); } }
static volatile uint64_t checksum;
static const uint8_t identity[] = {
    0,97,115,109,1,0,0,0,1,6,1,96,1,126,1,126,3,2,1,0,5,4,1,1,1,2,
    7,10,2,2,105,100,0,0,1,109,2,0,10,6,1,4,0,32,0,11
};
static const uint8_t imported[] = {
    0,97,115,109,1,0,0,0,1,6,1,96,1,126,1,126,2,7,1,1,104,1,102,0,0,
    3,2,1,0,5,4,1,1,1,2,7,11,2,3,114,117,110,0,1,1,109,2,0,10,8,1,6,0,32,0,16,0,11
};
static wasmd_status_t WASMD_CALL increment(uint64_t context, const wasmd_val_t *args,
    size_t nargs, wasmd_val_t *results, size_t nresults) {
    (void)context;
    if (nargs != 1 || nresults != 1) return 1;
    results[0] = args[0]; results[0].bits += 1; return 0;
}
static wasmd_handle_t engine, store, module, instance, host_module, host_instance;
static uint8_t buffer[4096];
static void setup(uint32_t backend) {
    uint32_t tag = WASMD_I64;
    check(wasmd_v1_engine_new(backend, &engine));
    check(wasmd_v1_store_new(engine, UINT64_C(1000000000), &store));
    check(wasmd_v1_module_compile(engine, identity, sizeof(identity), &module));
    check(wasmd_v1_instance_new(module, store, &instance));
    check(wasmd_v1_module_compile(engine, imported, sizeof(imported), &host_module));
    check(wasmd_v1_store_define_host(store,(const uint8_t*)"h",1,(const uint8_t*)"f",1,&tag,1,&tag,1,increment,0));
    check(wasmd_v1_instance_new_linked(host_module, store, &host_instance));
}
static void operation(unsigned which) {
    wasmd_val_t input = {WASMD_I64, 0, 41}, output = {0,0,0};
    uint32_t param=0, result=0;
    size_t count=0, pcount=0, rcount=0;
    wasmd_handle_t child_store=0, child_instance=0;
    size_t length = which < 6 ? 64 : 4096;
    switch (which) {
    case 0:
        require(wasmd_v1_abi_version() == WASMD_ABI_CURRENT); checksum += WASMD_ABI_CURRENT; break;
    case 1:
        check(wasmd_v1_instance_signature(instance,store,(const uint8_t*)"id",2,&param,1,&pcount,&result,1,&rcount));
        require(param==WASMD_I64 && result==WASMD_I64 && pcount==1 && rcount==1); checksum += result; break;
    case 2: case 3:
        check(wasmd_v1_instance_call(which==2 ? instance : host_instance,store,
            (const uint8_t*)(which==2 ? "id" : "run"),which==2 ? 2 : 3,&input,1,&output,1,&count));
        require(count==1 && output.tag==WASMD_I64 && output.reserved==0 && output.bits==(which==2 ? 41u : 42u));
        checksum += output.bits; break;
    case 4: case 6:
        check(wasmd_v1_memory_read(instance,store,(const uint8_t*)"m",1,0,buffer,length)); checksum += buffer[length-1]; break;
    case 5: case 7:
        buffer[length-1] = 7;
        check(wasmd_v1_memory_write(instance,store,(const uint8_t*)"m",1,0,buffer,length)); checksum += buffer[length-1]; break;
    case 8:
        check(wasmd_v1_store_new(engine,1000,&child_store));
        check(wasmd_v1_instance_new(module,child_store,&child_instance));
        check(wasmd_v1_handle_delete(child_instance)); check(wasmd_v1_handle_delete(child_store)); checksum += 1; break;
    default: exit(5);
    }
}
int main(int argc, char **argv) {
    static const char *names[] = {"version_floor","signature_i64","call_i64","host_i64",
        "read_64","write_64","read_4096","write_4096","store_instance_cycle"};
    unsigned which, sample, iteration, iterations;
    uint32_t backend;
    if (argc != 2 || (strcmp(argv[1],"0") && strcmp(argv[1],"1"))) return 1;
    backend = (uint32_t)(argv[1][0]-'0');
    setup(backend);
    puts("schema,backend,case,sample,iterations,elapsed_ns,checksum");
    for (which=0; which<9; which++) {
        iterations = which==8 ? 200 : 20000;
        for (sample=0; sample<33; sample++) {
            double begin, elapsed;
            check(wasmd_v1_store_set_fuel(store,UINT64_C(1000000000)));
            begin=now_ns();
            for (iteration=0; iteration<iterations; iteration++) operation(which);
            elapsed=now_ns()-begin;
            require(elapsed>0);
            if (sample>=3) printf("1,%u,%s,%u,%u,%.0f,%llu\n",(unsigned)backend,names[which],sample-3,iterations,elapsed,(unsigned long long)checksum);
        }
    }
    check(wasmd_v1_handle_delete(host_instance)); check(wasmd_v1_handle_delete(host_module));
    check(wasmd_v1_handle_delete(instance)); check(wasmd_v1_handle_delete(module));
    check(wasmd_v1_handle_delete(store)); check(wasmd_v1_handle_delete(engine));
    return 0;
}
