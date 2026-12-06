# one-true-awk workload for profiling: fields, arrays, regex, string functions, printf
{
    n++
    sum += $2
    fsum += $3
    for (i = 4; i <= NF; i++) {
        cnt[$i]++
        total_len += length($i)
    }
    if ($0 ~ /gamma[0-9]+ .*loop/) m++
    s = $4
    gsub(/[aeiou]/, "_", s)
    if (substr(s, 1, 3) == "_lp") q++
    k = index($0, "memory")
    idx += k
    parts = split($0, arr, " ")
    pc += parts
    out = sprintf("%d:%s:%.2f", $1, toupper(substr($4, 1, 2)), $3 * 2)
    ol += length(out)
}
END {
    c = 0
    for (w in cnt) c++
    printf "%d %d %.3f %d %d %d %d %d %d %d\n", n, sum, fsum, c, total_len, m, q, idx, pc, ol
}
