| operation | nife ns/op | Linux row | Linux ns/op | nife / Linux |
|---|---|---|---|---|
| fs_seq_write | 15,469,512 (12,940,031 to 17,271,237, n=5) | fs_direct_seq_write | 1,665,200 (1,524,719 to 2,687,788, n=5) | 9.3x |
| fs_seq_write | 15,469,512 (12,940,031 to 17,271,237, n=5) | fs_buffered_seq_write | 3,894,444 (3,534,362 to 4,384,612, n=5) | 4.0x |
| fs_seq_read | 5,364,087 (5,105,825 to 5,729,975, n=5) | fs_direct_seq_read | 1,020,419 (883,006 to 1,302,212, n=5) | 5.3x |
| fs_seq_read | 5,364,087 (5,105,825 to 5,729,975, n=5) | fs_buffered_seq_read | 285,919 (241,338 to 293,531, n=5) | 18.8x |
| fs_rand_read | 5,125,200 (4,702,231 to 6,159,750, n=5) | fs_direct_rand_read | 705,719 (569,719 to 1,127,394, n=5) | 7.3x |
| fs_rand_read | 5,125,200 (4,702,231 to 6,159,750, n=5) | fs_buffered_rand_read | 392,644 (365,256 to 395,656, n=5) | 13.1x |
| fs_rand_write | 12,673,343 (11,907,825 to 41,765,275, n=5) | fs_direct_rand_write | 688,288 (598,706 to 815,475, n=5) | 18.4x |
| fs_rand_write | 12,673,343 (11,907,825 to 41,765,275, n=5) | fs_buffered_rand_write | 291,169 (288,412 to 296,069, n=5) | 43.5x |
| fs_ops_create | 10,526,649 (8,934,564 to 14,227,682, n=5) | fs_ops_create | 742,571 (724,704 to 756,936, n=5) | 14.2x |
| fs_ops_create | 10,526,649 (8,934,564 to 14,227,682, n=5) | sync_fs_ops_create | 11,005,331 (10,841,579 to 12,305,923, n=5) | 1.0x |
| fs_ops_stat | 500,023 (486,678 to 789,043, n=5) | fs_ops_stat | 68,984 (65,982 to 73,234, n=5) | 7.2x |
| fs_ops_stat | 500,023 (486,678 to 789,043, n=5) | fs_ops_stat_path | 37,280 (34,656 to 40,477, n=5) | 13.4x |
| fs_ops_list | 874,350 (818,168 to 1,460,006, n=5) | fs_ops_list | 2,473,719 (2,398,881 to 2,502,081, n=5) | 0.4x |
| fs_ops_list | 874,350 (818,168 to 1,460,006, n=5) | fs_ops_list_cold | 3,007,400 (2,791,200 to 3,216,500, n=5) | 0.3x |
| fs_ops_rename | 8,322,971 (8,163,209 to 10,471,320, n=5) | fs_ops_rename | 508,133 (496,110 to 523,760, n=5) | 16.4x |
| fs_ops_rename | 8,322,971 (8,163,209 to 10,471,320, n=5) | sync_fs_ops_rename | 10,722,232 (10,486,114 to 11,207,491, n=5) | 0.8x |
| fs_ops_unlink | 8,704,165 (8,242,076 to 14,862,155, n=5) | fs_ops_unlink | 374,682 (365,734 to 433,602, n=5) | 23.2x |
| fs_ops_unlink | 8,704,165 (8,242,076 to 14,862,155, n=5) | sync_fs_ops_unlink | 18,570,919 (16,751,221 to 19,853,971, n=5) | 0.5x |
| fs_ops_fsync | 42,721,087 (7,924,425 to 166,366,681, n=5) | fs_ops_fsync | 13,005,138 (9,095,012 to 13,285,138, n=5) | 3.3x |
| fs_ops_fsync | 42,721,087 (7,924,425 to 166,366,681, n=5) | sync_fs_ops_fsync | 10,409,638 (8,580,000 to 13,066,594, n=5) | 4.1x |
