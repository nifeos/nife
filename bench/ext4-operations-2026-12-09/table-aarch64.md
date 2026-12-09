| operation | nife ns/op | Linux row | Linux ns/op | nife / Linux |
|---|---|---|---|---|
| fs_seq_write | 15,264,988 (13,197,625 to 18,645,290, n=5) | fs_direct_seq_write | 1,693,153 (1,565,387 to 1,764,771, n=5) | 9.0x |
| fs_seq_write | 15,264,988 (13,197,625 to 18,645,290, n=5) | fs_buffered_seq_write | 1,066,696 (967,378 to 1,902,692, n=5) | 14.3x |
| fs_seq_read | 5,532,612 (5,364,269 to 5,918,275, n=5) | fs_direct_seq_read | 996,341 (874,725 to 1,116,169, n=5) | 5.6x |
| fs_seq_read | 5,532,612 (5,364,269 to 5,918,275, n=5) | fs_buffered_seq_read | 317,208 (228,747 to 407,152, n=5) | 17.4x |
| fs_rand_read | 5,528,736 (5,400,373 to 6,282,535, n=5) | fs_direct_rand_read | 718,411 (690,975 to 773,489, n=5) | 7.7x |
| fs_rand_read | 5,528,736 (5,400,373 to 6,282,535, n=5) | fs_buffered_rand_read | 164,713 (112,261 to 207,516, n=5) | 33.6x |
| fs_rand_write | 11,869,399 (11,132,799 to 12,533,778, n=5) | fs_direct_rand_write | 755,693 (712,060 to 1,279,873, n=5) | 15.7x |
| fs_rand_write | 11,869,399 (11,132,799 to 12,533,778, n=5) | fs_buffered_rand_write | 233,627 (173,586 to 246,497, n=5) | 50.8x |
| fs_ops_create | 9,135,107 (8,833,929 to 19,826,308, n=5) | fs_ops_create | 488,268 (463,015 to 515,447, n=5) | 18.7x |
| fs_ops_create | 9,135,107 (8,833,929 to 19,826,308, n=5) | sync_fs_ops_create | 9,756,430 (6,921,110 to 9,965,276, n=5) | 0.9x |
| fs_ops_stat | 423,914 (419,301 to 442,920, n=5) | fs_ops_stat | 72,392 (64,938 to 92,480, n=5) | 5.9x |
| fs_ops_stat | 423,914 (419,301 to 442,920, n=5) | fs_ops_stat_path | 33,402 (30,820 to 35,825, n=5) | 12.7x |
| fs_ops_list | 728,540 (718,505 to 746,608, n=5) | fs_ops_list | 1,489,777 (1,436,265 to 1,614,905, n=5) | 0.5x |
| fs_ops_list | 728,540 (718,505 to 746,608, n=5) | fs_ops_list_cold | 2,436,160 (1,993,664 to 3,094,352, n=5) | 0.3x |
| fs_ops_rename | 8,452,857 (7,591,430 to 12,155,292, n=5) | fs_ops_rename | 356,863 (340,154 to 364,945, n=5) | 23.7x |
| fs_ops_rename | 8,452,857 (7,591,430 to 12,155,292, n=5) | sync_fs_ops_rename | 10,030,629 (7,762,156 to 11,166,322, n=5) | 0.8x |
| fs_ops_unlink | 11,600,758 (8,819,253 to 13,447,226, n=5) | fs_ops_unlink | 228,292 (223,130 to 301,604, n=5) | 50.8x |
| fs_ops_unlink | 11,600,758 (8,819,253 to 13,447,226, n=5) | sync_fs_ops_unlink | 16,861,940 (15,028,636 to 17,348,339, n=5) | 0.7x |
| fs_ops_fsync | 112,988,087 (8,935,397 to 618,928,267, n=5) | fs_ops_fsync | 11,205,062 (10,792,790 to 13,384,194, n=5) | 10.1x |
| fs_ops_fsync | 112,988,087 (8,935,397 to 618,928,267, n=5) | sync_fs_ops_fsync | 14,191,287 (8,067,258 to 14,571,900, n=5) | 8.0x |
