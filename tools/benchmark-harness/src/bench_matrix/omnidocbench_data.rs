//! Pinned manifest identities for the two OmniDocBench reference cohorts.
//!
//! Generated from `cohorts/omnidocbench-native-v1.json` and `cohorts/omnidocbench-ocr-v1.json`
//! (100 text-layer pages, 50 scans) by `scripts/import_omnidocbench.py --select`. Keep the fixture
//! order and per-fixture document stems identical to those manifests; the release contract tests
//! and `benchmark-harness cohort-contract` both compare against them.

use super::*;

const OMNIDOCBENCH_NATIVE_COHORT: &str = "omnidocbench-native-v1";
const OMNIDOCBENCH_NATIVE_MANIFEST_NAME: &str = "omnidocbench-native-v1";
const OMNIDOCBENCH_NATIVE_MANIFEST_BLAKE3: &str = "f2c0aa223b01bab4977922acf253560465398ca28a1b93693851937059748426";
const OMNIDOCBENCH_NATIVE_BATCH_SIZE: usize = 10;
const OMNIDOCBENCH_NATIVE_FIXTURES: &[&str] = &[
    "omnidocbench/omnidoc_yanbaopptmerge_yanbaoPPT_120.json",
    "omnidocbench/omnidoc_yanbaopptmerge_yanbaoPPT_5945.json",
    "omnidocbench/omnidoc_yanbaopptmerge_SE20_pdf_2_eb2d3060.json",
    "omnidocbench/omnidoc_yanbaor2_yanbaoPPT_916.json",
    "omnidocbench/omnidoc_yanbaopptmerge_yanbaoPPT_1090.json",
    "omnidocbench/omnidoc_yanbaopptmerge_yanbaoPPT_2460.json",
    "omnidocbench/omnidoc_yanbaopptmerge_yanbaoPPT_1225.json",
    "omnidocbench/omnidoc_yanbaopptmerge_yanbaoPPT_1820.json",
    "omnidocbench/omnidoc_yanbaopptmerge_yanbaoPPT_2545.json",
    "omnidocbench/omnidoc_yanbaopptmerge_yanbaoPPT_2950.json",
    "omnidocbench/omnidoc_yanbaopptmerge_yanbaoPPT_4285.json",
    "omnidocbench/omnidoc_yanbaopptmerge_yanbaoPPT_4460.json",
    "omnidocbench/omnidoc_yanbaopptmerge_yanbaoPPT_4660.json",
    "omnidocbench/omnidoc_yanbaopptmerge_yanbaoPPT_685.json",
    "omnidocbench/omnidoc_yanbaopptmerge_yanbaoPPT_70.json",
    "omnidocbench/omnidoc_yanbaor2_5e0df1ef7b30d8982c5cd3665f60d5b7a92d3ba7bb1b76c61b8a01777cebc7a6_pdf_19_410ddbf3.json",
    "omnidocbench/omnidoc_docstructbench_llm-raw-scihub-o_O-j_msec_2003_09_055_pdf_1_c50bc295.json",
    "omnidocbench/omnidoc_docstructbench_llm-raw-scihub-o_O-s0167-8655_2801_2900019-8_pdf_10_a550e863.json",
    "omnidocbench/omnidoc_docstructbench_llm-raw-scihub-o_O-s10653-010-9369-8_pdf_11_b31a0502.json",
    "omnidocbench/omnidoc_scihub_jee_2Ftoaa103_pdf_2_2674d391.json",
    "omnidocbench/omnidoc_scihub_mol_66_4_921_pdf_1_5ed040e8.json",
    "omnidocbench/omnidoc_scihub_pssa_201330411_pdf_0_5b076ece.json",
    "omnidocbench/omnidoc_docstructbench_llm-raw-scihub-o_O-ajhb_10190_pdf_5_f8730adf.json",
    "omnidocbench/omnidoc_docstructbench_llm-raw-scihub-o_O-j_physletb_2004_02_015_pdf_4_deb60bbd.json",
    "omnidocbench/omnidoc_docstructbench_llm-raw-scihub-o_O-s00128-007-9344-y_pdf_5_b87adf01.json",
    "omnidocbench/omnidoc_scihub_j_1528-1167_2008_01552_x_pdf_3_2681144f.json",
    "omnidocbench/omnidoc_scihub_s00586-010-1656-7_pdf_3_0f333610.json",
    "omnidocbench/omnidoc_scihub_s00894-012-1568-z_pdf_2_43336cfd.json",
    "omnidocbench/omnidoc_scihub_s00381-021-05138-3_pdf_3_b14554b6.json",
    "omnidocbench/omnidoc_docstructbench_llm-raw-the-eye-o_O-1995_2418_pdf_1_6f134a48.json",
    "omnidocbench/omnidoc_yanbaor2_f832cad1f46c067198e9df95ae7b150213f16805037c1a5725e72245010d3e97_pdf_3_e6bf4953.json",
    "omnidocbench/omnidoc_yanbaor2_e2f6b15971d68a7f081216b0c0d8538cab413124fc8911f4db4fbb3d17f167c4_pdf_14_e72abe6c.json",
    "omnidocbench/omnidoc_yanbaor2_ey-political-guidelines-next-commission_pdf_14_b0c31ac4.json",
    "omnidocbench/omnidoc_jiaocaineedrop_math-134115_pdf_670_71186b95.json",
    "omnidocbench/omnidoc_yanbaopptmerge_e60b3b61281e87ddf42f9321a9e6ef9d_pdf_159_ece7f258.json",
    "omnidocbench/omnidoc_docstructbench_enbook-zlib-o_O-17208435_pdf_105_5c9f1f59.json",
    "omnidocbench/omnidoc_yanbaor2_22297b092df74748ad1cd50ad9045024d5bac9f423854a04cc8dbfb428c4deb7_pdf_5_2176208b.json",
    "omnidocbench/omnidoc_docstructbench_dianzishu_zhongwenzaixian-o_O-63690689_pdf_134_a7715f7b.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_3928.json",
    "omnidocbench/omnidoc_docstructbench_dianzishu_zhongwenzaixian-o_O-61465568_pdf_186_cf89f233.json",
    "omnidocbench/omnidoc_docstructbench_dianzishu_zhongwenzaixian-o_O-61570078_pdf_315_d1456e13.json",
    "omnidocbench/omnidoc_docstructbench_dianzishu_zhongwenzaixian-o_O-63674848_pdf_101_ed34508b.json",
    "omnidocbench/omnidoc_docstructbench_dianzishu_zhongwenzaixian-o_O-63711094_pdf_56_3eca3649.json",
    "omnidocbench/omnidoc_yanbaor2_0aa9545ccbc482a37e3b55c96897f0f24cee08bb80c7addfb0c219814af44a3b_pdf_27_d2c0a73c.json",
    "omnidocbench/omnidoc_yanbaor2_0ef01b835238626f3589faa671abdfb832f2b98987eadad53cb2e35699dcc039_pdf_13_2a4ba038.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_1840.json",
    "omnidocbench/omnidoc_docstructbench_enbook-zlib-o_O-17761417_pdf_894_97f83604.json",
    "omnidocbench/omnidoc_jiaocaineedrop_glossary_pdf_7_490bfe6c.json",
    "omnidocbench/omnidoc_jiaocaineedrop_chap10_pdf_8_4b61d03c.json",
    "omnidocbench/omnidoc_jiaocaineedrop_chem-97961_pdf_128_d14b4011.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_1417.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_541.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_472.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_2002.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_2412.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_397.json",
    "omnidocbench/omnidoc_jiaocaineedrop_Chapter9_pdf_46_f1088d40.json",
    "omnidocbench/omnidoc_docstructbench_llm-raw-the-eye-o_O-Character_20Sheet_20-_20Form_20Fillable_pdf_2_29a5aa87.json",
    "omnidocbench/omnidoc_jiaocaineedrop_AMC8_V5_pdf_64_f9f5eb60.json",
    "omnidocbench/omnidoc_jiaocaineedrop_chap5_pdf_4_97b6b078.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_2193.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_2554.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_664.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_3146.json",
    "omnidocbench/omnidoc_yanbaor2_yanbaoPPT_5627.json",
    "omnidocbench/omnidoc_yanbaor2_ey-icl-harnessing-the-power-of-data_pdf_13_36361eda.json",
    "omnidocbench/omnidoc_docstructbench_llm-raw-the-eye-o_O-TFT-Traveller_pdf_6_d312200c.json",
    "omnidocbench/omnidoc_yanbaor2_yanbaoPPT_3745.json",
    "omnidocbench/omnidoc_docstructbench_enbook-zlib-o_O-21882649_pdf_3_b178d3f5.json",
    "omnidocbench/omnidoc_yanbaor2_decf70a006d6f8f66725ead2f27b248a911016d258a236cefcdd26c6aff1d463_pdf_40_1846ed64.json",
    "omnidocbench/omnidoc_yanbaor2_2bb182d656d09ada0534548b3ed375c020750a3e5e949d4ea0ea20536bcbeb20_pdf_0_2a8c4299.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_1812.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_947.json",
    "omnidocbench/omnidoc_yanbaor2_ec10ef335b55af1612e6ab51b5ebdff506d496da9eb8c17c74fe2751661c22f7_pdf_1_2e04cfa3.json",
    "omnidocbench/omnidoc_yanbaor2_bc193526614fd5857f7b5254e67bced76222cf3396b01e516303b92609a20075_pdf_14_43e38350.json",
    "omnidocbench/omnidoc_yanbaor2_9be04f6bcbe2c6afc83f0751eb05e361872f9673ccd4bec49cf844c66f34bff0_pdf_19_683c30b9.json",
    "omnidocbench/omnidoc_newspaper_fe5ed29024932fad071afc53807b16ba_4.json",
    "omnidocbench/omnidoc_newspaper_5e266dfd9c498cab274e12a7b4a75755_3.json",
    "omnidocbench/omnidoc_newspaper_d4ed0f39df940849b16439f49873ff5c_1.json",
    "omnidocbench/omnidoc_newspaper_d7fe1132386670993aae3dabc6247bc9_2.json",
    "omnidocbench/omnidoc_newspaper_fe5ed29024932fad071afc53807b16ba_1.json",
    "omnidocbench/omnidoc_newspaper_0b1bb8d03b4287eb95f67b68c2cf9f92_1.json",
    "omnidocbench/omnidoc_newspaper_2140e879cd0d3c1b5ba2ea1e3a75aab6_1.json",
    "omnidocbench/omnidoc_newspaper_26f4ed67a5e8922e7d42b35d317ebf4b_1.json",
    "omnidocbench/omnidoc_newspaper_4b4ad1f6cba28a4844d7ffa9306223a4_1.json",
    "omnidocbench/omnidoc_newspaper_73fc8720a9b2798307ba43a8b8e47b5e_1.json",
    "omnidocbench/omnidoc_newspaper_75bb60c3be9959e1be400d6b8281fea1_1.json",
    "omnidocbench/omnidoc_newspaper_7746db2ad2ea24c827eac60244375bbf_1.json",
    "omnidocbench/omnidoc_newspaper_b95d1d8eb0d756cc94a5d8b5db3cf69b_1.json",
    "omnidocbench/omnidoc_newspaper_fe2c8b45b2a086cd75984640bb3080e1_1.json",
    "omnidocbench/omnidoc_eastmoney_34d623c64d12b5f02ffe4bff74f464b368270b1d6930192876bfe353d8fd6c30_pdf_0_3a87c032.json",
    "omnidocbench/omnidoc_yanbaor2_8072f7ea9b3083ff5e8f9bfbba591771e61115039c96fda1c8ea391a7570f098_pdf_5_ebe9df30.json",
    "omnidocbench/omnidoc_eastmoney_7c25f92e2ab21d83e1eada0e40a68e3151e7c1c2d673ddb12b0242fa3ab931ab_pdf_13_9ca7b0f3.json",
    "omnidocbench/omnidoc_eastmoney_8b3e01e3cd92a034f45945887a5170602774a8480effda5bd791451578a93b7d_pdf_5_1e411ff6.json",
    "omnidocbench/omnidoc_eastmoney_c1c12db90c6ecfae16a8eafa49caecfbc0e5f5654140320fe127f7c09bde96c9_pdf_1_ce637eab.json",
    "omnidocbench/omnidoc_eastmoney_d08a4020e49029cf68b5dbf69e5ecaa40e969f918819c62579e5f4b1a357422f_pdf_3_1c8b2b31.json",
    "omnidocbench/omnidoc_eastmoney_ea59610b9b1a8f0df46f7a89da1116cbf256c772e1148f26017991e28c8bca21_pdf_18_eb20e34c.json",
    "omnidocbench/omnidoc_eastmoney_fca0676d8b0c4d3926a2d02229fa3372f87a45dbfbf7472773c6dbe04d35af65_pdf_3_3ffa05b6.json",
    "omnidocbench/omnidoc_yanbaopptmerge_5473246b8da789b9bfdeef53a70c4d72afd480415d5cbcedb83d105856710328_pdf_8_1060dd8b.json",
    "omnidocbench/omnidoc_yanbaopptmerge_baa6d02928efcac46ccf7dfd3859de565cfb0bea918ae0ec0eed50944a7c20b4_pdf_11_b14e3f08.json",
];
const OMNIDOCBENCH_NATIVE_DOCUMENT_STEMS: &[&str] = &[
    "omnidoc_yanbaopptmerge_yanbaoPPT_120",
    "omnidoc_yanbaopptmerge_yanbaoPPT_5945",
    "omnidoc_yanbaopptmerge_SE20_pdf_2_eb2d3060",
    "omnidoc_yanbaor2_yanbaoPPT_916",
    "omnidoc_yanbaopptmerge_yanbaoPPT_1090",
    "omnidoc_yanbaopptmerge_yanbaoPPT_2460",
    "omnidoc_yanbaopptmerge_yanbaoPPT_1225",
    "omnidoc_yanbaopptmerge_yanbaoPPT_1820",
    "omnidoc_yanbaopptmerge_yanbaoPPT_2545",
    "omnidoc_yanbaopptmerge_yanbaoPPT_2950",
    "omnidoc_yanbaopptmerge_yanbaoPPT_4285",
    "omnidoc_yanbaopptmerge_yanbaoPPT_4460",
    "omnidoc_yanbaopptmerge_yanbaoPPT_4660",
    "omnidoc_yanbaopptmerge_yanbaoPPT_685",
    "omnidoc_yanbaopptmerge_yanbaoPPT_70",
    "omnidoc_yanbaor2_5e0df1ef7b30d8982c5cd3665f60d5b7a92d3ba7bb1b76c61b8a01777cebc7a6_pdf_19_410ddbf3",
    "omnidoc_docstructbench_llm-raw-scihub-o_O-j_msec_2003_09_055_pdf_1_c50bc295",
    "omnidoc_docstructbench_llm-raw-scihub-o_O-s0167-8655_2801_2900019-8_pdf_10_a550e863",
    "omnidoc_docstructbench_llm-raw-scihub-o_O-s10653-010-9369-8_pdf_11_b31a0502",
    "omnidoc_scihub_jee_2Ftoaa103_pdf_2_2674d391",
    "omnidoc_scihub_mol_66_4_921_pdf_1_5ed040e8",
    "omnidoc_scihub_pssa_201330411_pdf_0_5b076ece",
    "omnidoc_docstructbench_llm-raw-scihub-o_O-ajhb_10190_pdf_5_f8730adf",
    "omnidoc_docstructbench_llm-raw-scihub-o_O-j_physletb_2004_02_015_pdf_4_deb60bbd",
    "omnidoc_docstructbench_llm-raw-scihub-o_O-s00128-007-9344-y_pdf_5_b87adf01",
    "omnidoc_scihub_j_1528-1167_2008_01552_x_pdf_3_2681144f",
    "omnidoc_scihub_s00586-010-1656-7_pdf_3_0f333610",
    "omnidoc_scihub_s00894-012-1568-z_pdf_2_43336cfd",
    "omnidoc_scihub_s00381-021-05138-3_pdf_3_b14554b6",
    "omnidoc_docstructbench_llm-raw-the-eye-o_O-1995_2418_pdf_1_6f134a48",
    "omnidoc_yanbaor2_f832cad1f46c067198e9df95ae7b150213f16805037c1a5725e72245010d3e97_pdf_3_e6bf4953",
    "omnidoc_yanbaor2_e2f6b15971d68a7f081216b0c0d8538cab413124fc8911f4db4fbb3d17f167c4_pdf_14_e72abe6c",
    "omnidoc_yanbaor2_ey-political-guidelines-next-commission_pdf_14_b0c31ac4",
    "omnidoc_jiaocaineedrop_math-134115_pdf_670_71186b95",
    "omnidoc_yanbaopptmerge_e60b3b61281e87ddf42f9321a9e6ef9d_pdf_159_ece7f258",
    "omnidoc_docstructbench_enbook-zlib-o_O-17208435_pdf_105_5c9f1f59",
    "omnidoc_yanbaor2_22297b092df74748ad1cd50ad9045024d5bac9f423854a04cc8dbfb428c4deb7_pdf_5_2176208b",
    "omnidoc_docstructbench_dianzishu_zhongwenzaixian-o_O-63690689_pdf_134_a7715f7b",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_3928",
    "omnidoc_docstructbench_dianzishu_zhongwenzaixian-o_O-61465568_pdf_186_cf89f233",
    "omnidoc_docstructbench_dianzishu_zhongwenzaixian-o_O-61570078_pdf_315_d1456e13",
    "omnidoc_docstructbench_dianzishu_zhongwenzaixian-o_O-63674848_pdf_101_ed34508b",
    "omnidoc_docstructbench_dianzishu_zhongwenzaixian-o_O-63711094_pdf_56_3eca3649",
    "omnidoc_yanbaor2_0aa9545ccbc482a37e3b55c96897f0f24cee08bb80c7addfb0c219814af44a3b_pdf_27_d2c0a73c",
    "omnidoc_yanbaor2_0ef01b835238626f3589faa671abdfb832f2b98987eadad53cb2e35699dcc039_pdf_13_2a4ba038",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_1840",
    "omnidoc_docstructbench_enbook-zlib-o_O-17761417_pdf_894_97f83604",
    "omnidoc_jiaocaineedrop_glossary_pdf_7_490bfe6c",
    "omnidoc_jiaocaineedrop_chap10_pdf_8_4b61d03c",
    "omnidoc_jiaocaineedrop_chem-97961_pdf_128_d14b4011",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_1417",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_541",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_472",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_2002",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_2412",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_397",
    "omnidoc_jiaocaineedrop_Chapter9_pdf_46_f1088d40",
    "omnidoc_docstructbench_llm-raw-the-eye-o_O-Character_20Sheet_20-_20Form_20Fillable_pdf_2_29a5aa87",
    "omnidoc_jiaocaineedrop_AMC8_V5_pdf_64_f9f5eb60",
    "omnidoc_jiaocaineedrop_chap5_pdf_4_97b6b078",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_2193",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_2554",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_664",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_3146",
    "omnidoc_yanbaor2_yanbaoPPT_5627",
    "omnidoc_yanbaor2_ey-icl-harnessing-the-power-of-data_pdf_13_36361eda",
    "omnidoc_docstructbench_llm-raw-the-eye-o_O-TFT-Traveller_pdf_6_d312200c",
    "omnidoc_yanbaor2_yanbaoPPT_3745",
    "omnidoc_docstructbench_enbook-zlib-o_O-21882649_pdf_3_b178d3f5",
    "omnidoc_yanbaor2_decf70a006d6f8f66725ead2f27b248a911016d258a236cefcdd26c6aff1d463_pdf_40_1846ed64",
    "omnidoc_yanbaor2_2bb182d656d09ada0534548b3ed375c020750a3e5e949d4ea0ea20536bcbeb20_pdf_0_2a8c4299",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_1812",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_947",
    "omnidoc_yanbaor2_ec10ef335b55af1612e6ab51b5ebdff506d496da9eb8c17c74fe2751661c22f7_pdf_1_2e04cfa3",
    "omnidoc_yanbaor2_bc193526614fd5857f7b5254e67bced76222cf3396b01e516303b92609a20075_pdf_14_43e38350",
    "omnidoc_yanbaor2_9be04f6bcbe2c6afc83f0751eb05e361872f9673ccd4bec49cf844c66f34bff0_pdf_19_683c30b9",
    "omnidoc_newspaper_fe5ed29024932fad071afc53807b16ba_4",
    "omnidoc_newspaper_5e266dfd9c498cab274e12a7b4a75755_3",
    "omnidoc_newspaper_d4ed0f39df940849b16439f49873ff5c_1",
    "omnidoc_newspaper_d7fe1132386670993aae3dabc6247bc9_2",
    "omnidoc_newspaper_fe5ed29024932fad071afc53807b16ba_1",
    "omnidoc_newspaper_0b1bb8d03b4287eb95f67b68c2cf9f92_1",
    "omnidoc_newspaper_2140e879cd0d3c1b5ba2ea1e3a75aab6_1",
    "omnidoc_newspaper_26f4ed67a5e8922e7d42b35d317ebf4b_1",
    "omnidoc_newspaper_4b4ad1f6cba28a4844d7ffa9306223a4_1",
    "omnidoc_newspaper_73fc8720a9b2798307ba43a8b8e47b5e_1",
    "omnidoc_newspaper_75bb60c3be9959e1be400d6b8281fea1_1",
    "omnidoc_newspaper_7746db2ad2ea24c827eac60244375bbf_1",
    "omnidoc_newspaper_b95d1d8eb0d756cc94a5d8b5db3cf69b_1",
    "omnidoc_newspaper_fe2c8b45b2a086cd75984640bb3080e1_1",
    "omnidoc_eastmoney_34d623c64d12b5f02ffe4bff74f464b368270b1d6930192876bfe353d8fd6c30_pdf_0_3a87c032",
    "omnidoc_yanbaor2_8072f7ea9b3083ff5e8f9bfbba591771e61115039c96fda1c8ea391a7570f098_pdf_5_ebe9df30",
    "omnidoc_eastmoney_7c25f92e2ab21d83e1eada0e40a68e3151e7c1c2d673ddb12b0242fa3ab931ab_pdf_13_9ca7b0f3",
    "omnidoc_eastmoney_8b3e01e3cd92a034f45945887a5170602774a8480effda5bd791451578a93b7d_pdf_5_1e411ff6",
    "omnidoc_eastmoney_c1c12db90c6ecfae16a8eafa49caecfbc0e5f5654140320fe127f7c09bde96c9_pdf_1_ce637eab",
    "omnidoc_eastmoney_d08a4020e49029cf68b5dbf69e5ecaa40e969f918819c62579e5f4b1a357422f_pdf_3_1c8b2b31",
    "omnidoc_eastmoney_ea59610b9b1a8f0df46f7a89da1116cbf256c772e1148f26017991e28c8bca21_pdf_18_eb20e34c",
    "omnidoc_eastmoney_fca0676d8b0c4d3926a2d02229fa3372f87a45dbfbf7472773c6dbe04d35af65_pdf_3_3ffa05b6",
    "omnidoc_yanbaopptmerge_5473246b8da789b9bfdeef53a70c4d72afd480415d5cbcedb83d105856710328_pdf_8_1060dd8b",
    "omnidoc_yanbaopptmerge_baa6d02928efcac46ccf7dfd3859de565cfb0bea918ae0ec0eed50944a7c20b4_pdf_11_b14e3f08",
];
const OMNIDOCBENCH_NATIVE_DOCUMENT_EXTENSIONS: &[&str] = &[
    "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf",
    "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf",
    "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf",
    "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf",
    "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf",
    "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf",
    "pdf", "pdf", "pdf", "pdf",
];

const OMNIDOCBENCH_OCR_COHORT: &str = "omnidocbench-ocr-v1";
const OMNIDOCBENCH_OCR_MANIFEST_NAME: &str = "omnidocbench-ocr-v1";
const OMNIDOCBENCH_OCR_MANIFEST_BLAKE3: &str = "c6ae8e89b8ce50a630a2c960e2e71ea38274bae85bc069d603ea8939b1774188";
const OMNIDOCBENCH_OCR_BATCH_SIZE: usize = 10;
const OMNIDOCBENCH_OCR_FIXTURES: &[&str] = &[
    "omnidocbench/omnidoc_yanbaopptmerge_yanbaoPPT_485.json",
    "omnidocbench/omnidoc_yanbaopptmerge_yanbaoPPT_4150.json",
    "omnidocbench/omnidoc_yanbaopptmerge_yanbaoPPT_4710.json",
    "omnidocbench/omnidoc_yanbaopptmerge_yanbaoPPT_520.json",
    "omnidocbench/omnidoc_docstructbench_llm-raw-scihub-o_O-s001280000131_pdf_5_1edc9467.json",
    "omnidocbench/omnidoc_yanbaor2_yanbaoPPT_2432.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_3009.json",
    "omnidocbench/omnidoc_yanbaor2_yanbaoPPT_5877.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_1449.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_942.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_961.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_2198.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_835.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_913.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_952.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_1959.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_2263.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_467.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_482.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_2124.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_980.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_769.json",
    "omnidocbench/omnidoc_jiaocaineedrop_2005_QP_pdf_5_2a3d5562.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_625.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_2360.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_1290.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_85.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_2604.json",
    "omnidocbench/omnidoc_jiaocaineedrop_bde81e42743067b574946698491d7f19_pdf_14_ee105fc4.json",
    "omnidocbench/omnidoc_jiaocai_f32828acecb4282c87eaa554d2e1db74e418cd6845843012463a3324028bdd9d_pdf_9_41a89c5b.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_3747.json",
    "omnidocbench/omnidoc_jiaocaineedrop_jiaocai_needrop_en_678.json",
    "omnidocbench/omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_113.json",
    "omnidocbench/omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_31.json",
    "omnidocbench/omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_51.json",
    "omnidocbench/omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_69.json",
    "omnidocbench/omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_8.json",
    "omnidocbench/omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_97.json",
    "omnidocbench/omnidoc_notes_1ba14cb325bc448f7201b20502ecf2b5_11.json",
    "omnidocbench/omnidoc_notes_1ba14cb325bc448f7201b20502ecf2b5_30.json",
    "omnidocbench/omnidoc_notes_1ba14cb325bc448f7201b20502ecf2b5_33.json",
    "omnidocbench/omnidoc_notes_1ba14cb325bc448f7201b20502ecf2b5_54.json",
    "omnidocbench/omnidoc_notes_1ba14cb325bc448f7201b20502ecf2b5_56.json",
    "omnidocbench/omnidoc_notes_1ba14cb325bc448f7201b20502ecf2b5_59.json",
    "omnidocbench/omnidoc_notes_1ba14cb325bc448f7201b20502ecf2b5_9.json",
    "omnidocbench/omnidoc_notes_9e951846094758afac08c620144e3a76_15.json",
    "omnidocbench/omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_2.json",
    "omnidocbench/omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_3.json",
    "omnidocbench/omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_92.json",
    "omnidocbench/omnidoc_yanbaopptmerge_e3b48594d5a2a6dc86b51244737f24867a0c1781e9f0e4fb52d96bbc6f9d95c7_pdf_3_cda49d53.json",
];
const OMNIDOCBENCH_OCR_DOCUMENT_STEMS: &[&str] = &[
    "omnidoc_yanbaopptmerge_yanbaoPPT_485",
    "omnidoc_yanbaopptmerge_yanbaoPPT_4150",
    "omnidoc_yanbaopptmerge_yanbaoPPT_4710",
    "omnidoc_yanbaopptmerge_yanbaoPPT_520",
    "omnidoc_docstructbench_llm-raw-scihub-o_O-s001280000131_pdf_5_1edc9467",
    "omnidoc_yanbaor2_yanbaoPPT_2432",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_3009",
    "omnidoc_yanbaor2_yanbaoPPT_5877",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_1449",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_942",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_961",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_2198",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_835",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_913",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_952",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_1959",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_2263",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_467",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_482",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_2124",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_980",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_769",
    "omnidoc_jiaocaineedrop_2005_QP_pdf_5_2a3d5562",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_625",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_2360",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_1290",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_85",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_2604",
    "omnidoc_jiaocaineedrop_bde81e42743067b574946698491d7f19_pdf_14_ee105fc4",
    "omnidoc_jiaocai_f32828acecb4282c87eaa554d2e1db74e418cd6845843012463a3324028bdd9d_pdf_9_41a89c5b",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_3747",
    "omnidoc_jiaocaineedrop_jiaocai_needrop_en_678",
    "omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_113",
    "omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_31",
    "omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_51",
    "omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_69",
    "omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_8",
    "omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_97",
    "omnidoc_notes_1ba14cb325bc448f7201b20502ecf2b5_11",
    "omnidoc_notes_1ba14cb325bc448f7201b20502ecf2b5_30",
    "omnidoc_notes_1ba14cb325bc448f7201b20502ecf2b5_33",
    "omnidoc_notes_1ba14cb325bc448f7201b20502ecf2b5_54",
    "omnidoc_notes_1ba14cb325bc448f7201b20502ecf2b5_56",
    "omnidoc_notes_1ba14cb325bc448f7201b20502ecf2b5_59",
    "omnidoc_notes_1ba14cb325bc448f7201b20502ecf2b5_9",
    "omnidoc_notes_9e951846094758afac08c620144e3a76_15",
    "omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_2",
    "omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_3",
    "omnidoc_notes_f7f010b78016aeebd76e56d9283eb67f_92",
    "omnidoc_yanbaopptmerge_e3b48594d5a2a6dc86b51244737f24867a0c1781e9f0e4fb52d96bbc6f9d95c7_pdf_3_cda49d53",
];
const OMNIDOCBENCH_OCR_DOCUMENT_EXTENSIONS: &[&str] = &[
    "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf",
    "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf",
    "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf", "pdf",
    "pdf", "pdf",
];

/// One markdown, single-file xberg cell for `pipeline`. The OmniDocBench cohorts are 100 and 50
/// one-page PDFs, so they stay markdown + single-file: a plaintext or batch leg would multiply the
/// same pages without adding a distinct comparison surface.
fn omnidocbench_xberg_entry(cohort: &str, pipeline: &str) -> MatrixEntry {
    matrix_entry(
        format!("benchmarks-rust-{pipeline}-markdown-single-file-{cohort}"),
        format!("xberg-markdown-{pipeline}"),
        OutputFormat::Markdown,
        ExecutionMode::SingleFile,
    )
}

/// The competitors that read a one-page PDF, each bounded to its single-file output. Competitor
/// cells are best-effort, like every per-format-family cohort's.
fn omnidocbench_competitor_entries(cohort: &str) -> Vec<MatrixEntry> {
    vec![
        markdown_single_file_entry("docling", cohort),
        markdown_single_file_entry("markitdown", cohort),
        markdown_single_file_entry("liteparse", cohort),
        markdown_single_file_entry("mineru", cohort),
        plaintext_single_file_entry("tika", cohort),
        plaintext_single_file_entry("unstructured", cohort),
    ]
    .into_iter()
    .map(MatrixEntry::into_optional)
    .collect()
}

/// The text-layer cohort's xberg cells are best-effort: one locked page
/// (`omnidoc_jiaocaineedrop_chap10_pdf_8_4b61d03c`) has a text layer poppler decodes but xberg's
/// native backend currently returns empty, so a required cell would gate publication on a known
/// extraction gap. The fixture-resolution check still fails the setup job if any page is missing,
/// so an optional cell can never hide a shrunken cohort.
fn omnidocbench_native_matrix(cohort: &str) -> Vec<MatrixEntry> {
    let mut matrix: Vec<MatrixEntry> = [
        omnidocbench_xberg_entry(cohort, "baseline"),
        omnidocbench_xberg_entry(cohort, "layout"),
    ]
    .into_iter()
    .map(MatrixEntry::into_optional)
    .collect();
    matrix.extend(omnidocbench_competitor_entries(cohort));
    // pymupdf4llm has no OCR path (`pymupdf4llm.to_markdown` only reads an existing text layer),
    // so it runs the text-layer cohort only: on the scans it would always return empty content
    // and could never clear the min-success-rate gate. ~keep
    matrix.push(markdown_single_file_entry("pymupdf4llm", cohort).into_optional());
    matrix
}

fn omnidocbench_ocr_matrix(cohort: &str) -> Vec<MatrixEntry> {
    let mut matrix = vec![
        omnidocbench_xberg_entry(cohort, "auto-ocr"),
        omnidocbench_xberg_entry(cohort, "sceptre-ort"),
    ];
    // MarkItDown's DefaultOnly OCR language policy rejects every fixture in this cohort. ~keep
    matrix.extend(
        omnidocbench_competitor_entries(cohort)
            .into_iter()
            .filter(|entry| entry.framework != "markitdown"),
    );
    matrix
}

pub(super) fn omnidocbench_native_contract() -> CohortContract {
    CohortContract {
        manifest_name: OMNIDOCBENCH_NATIVE_MANIFEST_NAME,
        manifest_blake3: OMNIDOCBENCH_NATIVE_MANIFEST_BLAKE3,
        batch_size: OMNIDOCBENCH_NATIVE_BATCH_SIZE,
        fixtures: OMNIDOCBENCH_NATIVE_FIXTURES,
        document_stems: OMNIDOCBENCH_NATIVE_DOCUMENT_STEMS,
        document_extensions: OMNIDOCBENCH_NATIVE_DOCUMENT_EXTENSIONS,
        matrix: omnidocbench_native_matrix(OMNIDOCBENCH_NATIVE_COHORT),
    }
}

pub(super) fn omnidocbench_ocr_contract() -> CohortContract {
    CohortContract {
        manifest_name: OMNIDOCBENCH_OCR_MANIFEST_NAME,
        manifest_blake3: OMNIDOCBENCH_OCR_MANIFEST_BLAKE3,
        batch_size: OMNIDOCBENCH_OCR_BATCH_SIZE,
        fixtures: OMNIDOCBENCH_OCR_FIXTURES,
        document_stems: OMNIDOCBENCH_OCR_DOCUMENT_STEMS,
        document_extensions: OMNIDOCBENCH_OCR_DOCUMENT_EXTENSIONS,
        matrix: omnidocbench_ocr_matrix(OMNIDOCBENCH_OCR_COHORT),
    }
}
