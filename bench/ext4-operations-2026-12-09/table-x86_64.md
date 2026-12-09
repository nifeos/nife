| operation | nife ns/op | Linux row | Linux ns/op | nife / Linux |
|---|---|---|---|---|
| fs_seq_write | 11,573,655 (8,914,588 to 12,431,894, n=5) | fs_direct_seq_write | 441,875 (275,820 to 534,262, n=5) | 26.2x |
| fs_seq_write | 11,573,655 (8,914,588 to 12,431,894, n=5) | fs_buffered_seq_write | 199,934 (137,157 to 274,104, n=5) | 57.9x |
| fs_seq_read | 4,323,790 (3,453,677 to 6,321,997, n=5) | fs_direct_seq_read | 264,557 (182,984 to 295,542, n=5) | 16.3x |
| fs_seq_read | 4,323,790 (3,453,677 to 6,321,997, n=5) | fs_buffered_seq_read | 29,203 (19,933 to 39,420, n=5) | 148.1x |
| fs_rand_read | 4,226,454 (3,878,115 to 5,288,980, n=5) | fs_direct_rand_read | 263,120 (204,405 to 369,112, n=5) | 16.1x |
| fs_rand_read | 4,226,454 (3,878,115 to 5,288,980, n=5) | fs_buffered_rand_read | 19,106 (14,887 to 28,248, n=5) | 221.2x |
| fs_rand_write | 8,535,485 (7,393,548 to 9,346,848, n=5) | fs_direct_rand_write | 252,599 (215,294 to 309,588, n=5) | 33.8x |
| fs_rand_write | 8,535,485 (7,393,548 to 9,346,848, n=5) | fs_buffered_rand_write | 62,586 (53,245 to 111,074, n=5) | 136.4x |
| fs_ops_create | 8,169,915 (4,722,501 to 12,921,354, n=5) | fs_ops_create | 37,527 (30,431 to 43,057, n=5) | 217.7x |
| fs_ops_create | 8,169,915 (4,722,501 to 12,921,354, n=5) | sync_fs_ops_create | 3,647,130 (3,200,905 to 3,829,582, n=5) | 2.2x |
| fs_ops_stat | 73,740 (64,754 to 94,309, n=5) | fs_ops_stat | 5,110 (4,671 to 6,069, n=5) | 14.4x |
| fs_ops_stat | 73,740 (64,754 to 94,309, n=5) | fs_ops_stat_path | 2,403 (2,063 to 3,045, n=5) | 30.7x |
| fs_ops_list | 576,259 (486,464 to 725,895, n=5) | fs_ops_list | 93,521 (89,715 to 99,723, n=5) | 6.2x |
| fs_ops_list | 576,259 (486,464 to 725,895, n=5) | fs_ops_list_cold | 385,610 (263,893 to 682,094, n=5) | 1.5x |
| fs_ops_rename | 4,724,170 (4,449,529 to 5,671,459, n=5) | fs_ops_rename | 25,093 (24,884 to 27,613, n=5) | 188.3x |
| fs_ops_rename | 4,724,170 (4,449,529 to 5,671,459, n=5) | sync_fs_ops_rename | 3,173,618 (2,826,262 to 3,368,253, n=5) | 1.5x |
| fs_ops_unlink | 5,594,019 (4,857,255 to 9,418,110, n=5) | fs_ops_unlink | 13,979 (13,881 to 25,003, n=5) | 400.2x |
| fs_ops_unlink | 5,594,019 (4,857,255 to 9,418,110, n=5) | sync_fs_ops_unlink | 6,682,274 (6,083,813 to 6,971,888, n=5) | 0.8x |
| fs_ops_fsync | 5,337,988 (4,424,338 to 5,920,475, n=5) | fs_ops_fsync | 3,788,324 (3,481,189 to 4,689,097, n=5) | 1.4x |
| fs_ops_fsync | 5,337,988 (4,424,338 to 5,920,475, n=5) | sync_fs_ops_fsync | 4,965,264 (4,618,218 to 5,110,417, n=5) | 1.1x |
