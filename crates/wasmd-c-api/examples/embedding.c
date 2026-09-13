#include "wasmd.h"
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
static void check(wasmd_status_t code) {
    if (code != WASMD_OK) { fprintf(stderr, "C embedding status=%u\n", (unsigned)code); exit(1); }
}
static wasmd_status_t WASMD_CALL increment(uint64_t context, const wasmd_val_t *args,
    size_t nargs, wasmd_val_t *results, size_t nresults) {
    if (nargs != 1 || nresults != 1 || args[0].tag != WASMD_I64) return 1;
    if (wasmd_v1_handle_delete(context) != WASMD_ERROR_BUSY) return 2;
    results[0] = args[0]; results[0].bits += 1;
    return WASMD_OK;
}
/* import h.f: (i64)->i64; export run calls it; export m is memory 1..2 pages. */
static const uint8_t wasm[] = {
    0,97,115,109,1,0,0,0, 1,6,1,96,1,126,1,126,
    2,7,1,1,104,1,102,0,0, 3,2,1,0, 5,4,1,1,1,2,
    7,11,2,3,114,117,110,0,1,1,109,2,0, 10,8,1,6,0,32,0,16,0,11
};
int main(void) {
    wasmd_handle_t engine=0, module=0, store=0, instance=0;
    uint32_t param=WASMD_I64, result=WASMD_I64, p=0, r=0;
    size_t plen=0, rlen=0, count=0;
    wasmd_val_t arg={WASMD_I64,0,41}, out={0,0,0};
    uint8_t source[4]={1,2,3,4}, destination[4]={0,0,0,0};
    uint64_t pages=0;
    if ((wasmd_v1_abi_version() >> 16) != 1 || wasmd_v1_abi_version() < WASMD_ABI_CURRENT) return 2;
    check(wasmd_v1_engine_new_limits(WASMD_BACKEND_INTERPRETER,2,64,4096,&engine));
    check(wasmd_v1_module_compile(engine,wasm,sizeof(wasm),&module));
    check(wasmd_v1_store_new(engine,10000,&store));
    check(wasmd_v1_store_define_host(store,(const uint8_t*)"h",1,(const uint8_t*)"f",1,
        &param,1,&result,1,increment,store));
    if (wasmd_v1_instance_new(module,store,&instance) != WASMD_ERROR_LINK) return 3;
    check(wasmd_v1_instance_new_linked(module,store,&instance));
    check(wasmd_v1_instance_signature(instance,store,(const uint8_t*)"run",3,&p,1,&plen,&r,1,&rlen));
    if (plen!=1 || rlen!=1 || p!=WASMD_I64 || r!=WASMD_I64) return 4;
    check(wasmd_v1_instance_call(instance,store,(const uint8_t*)"run",3,&arg,1,&out,1,&count));
    if (count!=1 || out.tag!=WASMD_I64 || out.bits!=42) return 5;
    check(wasmd_v1_memory_write(instance,store,(const uint8_t*)"m",1,65532,source,4));
    check(wasmd_v1_memory_read(instance,store,(const uint8_t*)"m",1,65532,destination,4));
    if (memcmp(source,destination,4)!=0) return 6;
    check(wasmd_v1_memory_grow(instance,store,(const uint8_t*)"m",1,1,&pages));
    if (pages!=1) return 7;
    check(wasmd_v1_memory_read(instance,store,(const uint8_t*)"m",1,65536,destination,4));
    if (destination[0] || destination[1] || destination[2] || destination[3]) return 8;
    if (wasmd_v1_memory_grow(instance,store,(const uint8_t*)"m",1,1,&pages)!=WASMD_ERROR_LIMIT) return 9;
    check(wasmd_v1_memory_size(instance,store,(const uint8_t*)"m",1,&pages));
    if (pages!=2) return 10;
    check(wasmd_v1_handle_delete(module)); check(wasmd_v1_handle_delete(engine));
    check(wasmd_v1_handle_delete(instance)); check(wasmd_v1_handle_delete(store));
    puts("wasmd C ABI v1.1: host=42 memory=ok");
    return 0;
}
