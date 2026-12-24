
## StarStack Lab (offline benchmark)

A standalone Python research workspace is available in [`lab/README.md`](lab/README.md). It unifies source inventory, SHA-256 provenance, image-sequence diagnostics, same-source output comparison, and HTML reporting without changing the Android production app. Start with `python tools/starstack_lab.py doctor` and `python tools/starstack_lab.py init ./starstack-lab --dataset-id my-session`.

## 星色校准星表包与非商业用途 (v68.32.0)

本应用当前为**非商业用途**（含 GitHub 非商业发布）。随包星表
`android-app/src/main/assets/spcc/gaia_dr3_g11.spccpack` 为 Gaia DR3
抽取子集（全天 phot_g_mean_mag <= 11，1,247,240 星的
ra/dec/phot_g_mean_mag/bp_rp，经 Gaia Archive TAP 查询后打包，
SFSPCC02 格网格式，CRC32 校验）。数据来源：ESA/Gaia/DPAC。

Credit: ESA/Gaia/DPAC。This work has made use of data from the
European Space Agency (ESA) mission Gaia
(https://www.cosmos.esa.int/gaia), processed by the Gaia Data
Processing and Analysis Consortium (DPAC).

Gaia 数据许可证为 **CC BY-NC 3.0 IGO**（Creative Commons
Attribution-NonCommercial 3.0 IGO，非商业、须署名）：
https://creativecommons.org/licenses/by-nc/3.0/igo/ 。
任何商业使用（包括直接或间接获利）必须事先向 ESA 申请授权
(data.licences@esa.int)；商用授权尚未确认。若本应用转为收费或
商用，必须先取得授权或移除本星表包，不得直接商用分发。
署名全文见 `android-app/src/main/assets/spcc/NOTICE-GAIA.txt`。

注：本应用的星色校准为 Gaia BP-RP 色指数回归（plate solving +
孔径测光 + 鲁棒线性回归），不是光谱积分 SPCC；无解时回退并标注
`approx-starcolor-not-spcc`。
