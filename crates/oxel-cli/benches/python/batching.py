from time import perf_counter_ns


def schedule(lengths, passes):
    checksum = 0
    for _ in range(passes):
        count = longest = 0
        for length in lengths:
            next_longest = length if length > longest else longest
            if next_longest * (count + 1) > 512:
                checksum += longest * count
                count, longest = 1, length
            else:
                count += 1
                longest = next_longest
        checksum += longest * count
    return checksum


lengths = [8, 63, 19, 96, 48, 128, 7, 20, 35, 17, 104, 55, 64, 15, 72, 31]
schedule(lengths, 20_000)
start = perf_counter_ns()
checksum = schedule(lengths, 200_000)
elapsed = perf_counter_ns() - start
print(checksum, elapsed, 1_000_000_000, sep="\n")
