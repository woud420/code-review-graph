#include <igraph.h>
#include <stdint.h>
#include <string.h>

#ifdef _WIN32
#include <windows.h>
#define open_library(path) LoadLibraryA(path)
#define symbol(handle, name) GetProcAddress(handle, name)
#define close_library(handle) FreeLibrary(handle)
#define LIB_NAME "libigraph-4.dll"
#else
#include <dlfcn.h>
#define open_library(path) dlopen(path, RTLD_NOW | RTLD_LOCAL)
#define symbol(handle, name) dlsym(handle, name)
#define close_library(handle) dlclose(handle)
#ifdef __APPLE__
#define LIB_NAME "libigraph.4.dylib"
#else
#define LIB_NAME "libigraph.so.4"
#endif
#endif

// The SDK supplies the layouts; resolving the C API at runtime keeps a missing
// optional library from preventing the CLI or MCP server from starting.
static void (*version)(const char **, int *, int *, int *);
static igraph_error_t (*create)(igraph_t *, const igraph_vector_int_t *, igraph_int_t, igraph_bool_t);
static void (*destroy)(igraph_t *);
static igraph_error_t (*int_init)(igraph_vector_int_t *, igraph_int_t);
static void (*int_destroy)(igraph_vector_int_t *);
static igraph_error_t (*real_init)(igraph_vector_t *, igraph_int_t);
static void (*real_destroy)(igraph_vector_t *);
static igraph_rng_t *(*set_rng)(igraph_rng_t *);
static igraph_error_handler_t *(*set_handler)(igraph_error_handler_t *);
static igraph_error_handler_t *ignore_error;
static igraph_error_t (*partition)(const igraph_t *, const igraph_vector_t *,
    igraph_leiden_objective_t, igraph_real_t, igraph_real_t, igraph_bool_t,
    igraph_int_t, igraph_vector_int_t *, igraph_int_t *, igraph_real_t *);

// Called exactly once, before passing ownership of the initialized API to Rust.
int crg_igraph_open(const char *override) {
    void *handle = open_library(override ? override : LIB_NAME);
#ifdef __APPLE__
    if (!handle && !override) handle = open_library("/opt/homebrew/lib/" LIB_NAME);
    if (!handle && !override) handle = open_library("/usr/local/lib/" LIB_NAME);
#endif
    if (!handle) return 0;
#define LOAD(field, sym) do { \
    void *address = (void *)symbol(handle, #sym); \
    if (!address) goto failed; \
    memcpy(&field, &address, sizeof(field)); \
} while (0)
    LOAD(version, igraph_version);
    int major, minor, patch;
    version(NULL, &major, &minor, &patch);
    if (major != 1 || minor != 0 || patch != 0) goto failed;
    LOAD(create, igraph_create); LOAD(destroy, igraph_destroy);
    LOAD(int_init, igraph_vector_int_init); LOAD(int_destroy, igraph_vector_int_destroy);
    LOAD(real_init, igraph_vector_init); LOAD(real_destroy, igraph_vector_destroy);
    LOAD(set_rng, igraph_rng_set_default); LOAD(set_handler, igraph_set_error_handler);
    LOAD(ignore_error, igraph_error_handler_ignore); LOAD(partition, igraph_community_leiden_simple);
    // Integer width is configurable within the same SONAME. A vector header
    // contains three pointers regardless of width, so check its byte stride.
    igraph_vector_int_t probe;
    if (int_init(&probe, 2)) goto failed;
    size_t stride_bytes = (size_t)((char *)probe.end - (char *)probe.stor_begin);
    int_destroy(&probe);
    if (stride_bytes != 2 * sizeof(igraph_int_t)) goto failed;
    return 1;
failed:
    close_library(handle);
    return 0;
}

extern uint32_t crg_leiden_bits(void *);
extern double crg_leiden_random(void *);
static igraph_uint_t bits(void *state) { return crg_leiden_bits(state); }
static const igraph_rng_type_t rng_type = {
    .name = "MT19937", .bits = 32, .get = bits, .get_real = crg_leiden_random
};

int crg_igraph_partition(int64_t vertices, int64_t edges, const int64_t *pairs,
                         const double *weights, double resolution, void *rng_state,
                         int64_t *result) {
    if (vertices > IGRAPH_INTEGER_MAX || edges > IGRAPH_INTEGER_MAX / 2) return IGRAPH_EOVERFLOW;
    igraph_rng_t rng = { &rng_type, rng_state, true };
    igraph_rng_t *saved_rng = set_rng(&rng);
    igraph_error_handler_t *saved_handler = set_handler(ignore_error);
    igraph_vector_int_t endpoints, membership;
    igraph_vector_t edge_weights;
    igraph_t graph;
    int status = int_init(&endpoints, 2 * edges);
    if (status) goto done;
    for (int64_t i = 0; i < 2 * edges; i++) VECTOR(endpoints)[i] = (igraph_int_t)pairs[i];
    status = create(&graph, &endpoints, vertices, false);
    if (status) goto free_endpoints;
    status = real_init(&edge_weights, edges);
    if (status) goto free_graph;
    memcpy(VECTOR(edge_weights), weights, (size_t)edges * sizeof(double));
    status = int_init(&membership, 0);
    if (status) goto free_weights;
    status = partition(&graph, &edge_weights, IGRAPH_LEIDEN_OBJECTIVE_MODULARITY,
                       resolution, 0.01, false, 2, &membership, NULL, NULL);
    if (!status) {
        for (int64_t i = 0; i < vertices; i++) result[i] = VECTOR(membership)[i];
    }
    int_destroy(&membership);
free_weights:
    real_destroy(&edge_weights);
free_graph:
    destroy(&graph);
free_endpoints:
    int_destroy(&endpoints);
done:
    set_handler(saved_handler);
    set_rng(saved_rng);
    return status;
}
