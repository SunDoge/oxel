from time import perf_counter_ns


def kernel(seed):
    state = seed
    for i in range(1_000_000):
        state = (state * 17 + i) % 251
    return state


checksum = sum(kernel(seed) for seed in range(8))
start = perf_counter_ns()
checksum += sum(kernel(seed) for seed in range(8, 40))
elapsed = perf_counter_ns() - start
print(checksum, elapsed, 1_000_000_000, sep="\n")
