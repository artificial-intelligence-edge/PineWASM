//! Binary64 inputs and nearest-even outputs. Each expected value was
//! evaluated from the exact input with MPFR at 256 bits, then rounded
//! to binary64. Keep the arguments as bits so neighboring inputs remain
//! distinct on every target.

use pinewasm_num::raw;

#[test]
fn exponential_rounds_across_normal_subnormal_and_overflow_boundaries() {
    #[rustfmt::skip]
    let cases = [
        (0x3ff0_0000_0000_0000, 0x4005_bf0a_8b14_5769),
        (0xc024_0000_0000_0000, 0x3f07_cd79_b564_7c9b),
        (0xc071_e000_0000_0000, 0x2624_f476_c6d7_ca23),
        (0x4060_0000_0000_0000, 0x4b79_5e54_c5dd_4217),
        (0xc087_4000_0000_0000, 0x0000_0000_0000_0002),
        (0x4085_e000_0000_0000, 0x7f0d_945d_f4f8_ec8e),
        (0xc085_e000_0000_0000, 0x00d1_4f2b_0fb9_307f),
        (0x4086_2e42_fefa_39ee, 0x7fef_ffff_ffff_fb2a),
        (0x4086_2e42_fefa_39ef, 0x7fef_ffff_ffff_ff2a),
        (0x4086_2e42_fefa_39f0, 0x7ff0_0000_0000_0000),
        (0xc087_4910_d52d_3051, 0x0000_0000_0000_0001),
        (0xc087_4910_d52d_3052, 0x0000_0000_0000_0000),
        (0xc087_4910_d52d_3053, 0x0000_0000_0000_0000),
        (0xc086_232b_dd7a_bcd1, 0x0010_0000_0000_027c),
        (0xc086_232b_dd7a_bcd2, 0x0010_0000_0000_007c),
        (0xc086_232b_dd7a_bcd3, 0x000f_ffff_ffff_fe7c),
    ];
    for (x, expected) in cases {
        let x = f64::from_bits(x);
        assert_eq!(raw::exp(x).to_bits(), expected, "exp({x:e})");
    }
}

#[test]
fn powers_keep_dyadic_ties_and_small_logarithms() {
    #[rustfmt::skip]
    let cases = [
        (0x4008_0000_0000_0000, 0x400e_0000_0000_0000, 0x404e_c5f9_f49e_658f),
        (0x400e_0000_0000_0000, 0xbfe0_0000_0000_0000, 0x3fe0_8654_a2d4_f6db),
        (0x400e_0000_0000_0000, 0xbffe_0000_0000_0000, 0x3fb5_7993_a7f7_78d9),
        (0x4030_4000_0000_0000, 0x4050_8000_0000_0000, 0x5086_4224_267d_278b),
        (0x4008_0000_0000_0000, 0x4041_0000_0000_0000, 0x434d_9fe7_7988_1944),
        (0xc008_0000_0000_0000, 0x4040_8000_0000_0000, 0xc333_bfef_a65a_bb83),
        (0xc008_0000_0000_0000, 0x4041_0000_0000_0000, 0x434d_9fe7_7988_1944),
        (0x4022_0000_0000_0000, 0x4030_8000_0000_0000, 0x4333_bfef_a65a_bb83),
        (0x4039_0000_0000_0000, 0x4027_0000_0000_0000, 0x4345_2d02_c7e1_4af6),
        (0x4022_0000_0000_0000, 0x3fe0_0000_0000_0000, 0x4008_0000_0000_0000),
        (0x4000_0000_0000_0000, 0xc090_cc00_0000_0000, 0x0000_0000_0000_0000),
        (0x4000_0000_0000_0000, 0xc090_c800_0000_0000, 0x0000_0000_0000_0001),
        (0x3ff0_0000_0000_0001, 0x4330_0000_0000_0000, 0x4005_bf0a_8b14_5769),
        (0x3fef_ffff_ffff_ffff, 0x4340_0000_0000_0000, 0x3fd7_8b56_362c_ef37),
        (0x3fef_ffff_ffff_ffff, 0xc340_0000_0000_0000, 0x4005_bf0a_8b14_576a),
        (0x3fef_ffff_ffff_ffff, 0x43d0_0000_0000_0000, 0x11c4_4109_edb2_088f),
        (0x4000_0000_0000_0000, 0xc08f_f000_0000_0000, 0x0010_0000_0000_0000),
        (0x4024_0000_0000_0000, 0x4036_0000_0000_0000, 0x4480_f0cf_064d_d592),
        (0x4024_0000_0000_0000, 0x4037_0000_0000_0000, 0x44b5_2d02_c7e1_4af6),
        (0x4024_0000_0000_0000, 0xc069_0000_0000_0000, 0x1668_7e92_154e_f7ac),
        (0x0000_0000_0000_0001, 0x3fd0_0000_0000_0000, 0x2f26_a09e_667f_3bcd),
        (0x0000_0000_0000_0001, 0x3fc0_0000_0000_0000, 0x378a_e89f_995a_d3ad),
    ];
    for (x, y, expected) in cases {
        let (x, y) = (f64::from_bits(x), f64::from_bits(y));
        assert_eq!(raw::powf(x, y).to_bits(), expected, "pow({x:e}, {y:e})");
    }
}

#[test]
fn trigonometry_covers_neighboring_poles_and_the_full_exponent_range() {
    // Input, sine, cosine, tangent.
    #[rustfmt::skip]
    let cases = [
        (0xc05a_e800_0000_0000, 0xbfe7_3228_831f_f71b, 0x3fe6_0b53_bbd7_d15b, 0xbff0_d5fe_065b_6d7d),
        (0xc05d_f000_0000_0000, 0xbfd7_1cc0_228a_13c9, 0x3fed_d72a_e006_1f1b, 0xbfd8_c8ef_5546_51fd),
        (0xc029_4000_0000_0000, 0xbfae_0044_df9e_c7d5, 0x3fef_f1ec_a6f1_4136, 0xbfae_0d7c_f1ee_2c43),
        (0xc025_0000_0000_0000, 0x3fec_2677_b8f0_4315, 0xbfde_6f32_7072_1e39, 0xbffd_9930_bc49_e27b),
        (0xc03d_0000_0000_0000, 0x3fe5_3c7d_20a6_c9e7, 0xbfe7_f016_5831_4e47, 0xbfec_6379_639f_ccf7),
        (0xc033_8000_0000_0000, 0xbfe3_6095_261b_d54c, 0x3fe9_7750_f4a0_946a, 0xbfe8_5956_2e43_c8bc),
        (0xc03d_4000_0000_0000, 0x3fea_7f98_3570_e821, 0xbfe1_f092_2fc7_617e, 0xbff7_a21e_93a6_0eda),
        (0x3ff9_21fb_5444_2d17, 0x3ff0_0000_0000_0000, 0x3cb4_6989_8cc5_1702, 0x4329_153d_9443_ed0b),
        (0x3ff9_21fb_5444_2d18, 0x3ff0_0000_0000_0000, 0x3c91_a626_3314_5c07, 0x434d_0296_7c31_cdb5),
        (0x3ff9_21fb_5444_2d19, 0x3ff0_0000_0000_0000, 0xbca7_2cec_e675_d1fd, 0xc336_17a1_5494_767a),
        (0x410f_ffff_ffff_ffff, 0xbfb5_8809_c5ae_56bc, 0xbfef_e2f9_378c_8f29, 0x3fb5_9ba3_664c_5fe6),
        (0x4110_0000_0000_0000, 0xbfb5_8809_c5ce_39b6, 0xbfef_e2f9_378c_3909, 0x3fb5_9ba3_666c_9a43),
        (0x4110_0000_0000_0001, 0xbfb5_8809_c60d_ffa8, 0xbfef_e2f9_378b_8cc8, 0x3fb5_9ba3_66ad_0efd),
        (0x4310_0000_0000_0000, 0x3fdf_c4f5_e3aa_eddb, 0x3feb_c771_1009_e00b, 0x3fe2_4c5e_153a_88ae),
        (0x4a51_1b0e_c57e_649a, 0xbfde_c083_ac81_db28, 0x3fec_1057_1455_1003, 0xbfe1_8859_16b6_549d),
        (0x5f13_8d35_2e50_96af, 0x3fe6_19a6_5c35_54bd, 0xbfe7_2483_7ff0_5667, 0xbfee_8eff_dfae_250d),
        (0x7e37_e43c_8800_759c, 0xbfea_2c16_b010_e385, 0xbfe2_6990_22ad_c4c1, 0x3ff6_be41_1f37_ac77),
        (0x7fef_ffff_ffff_ffff, 0x3f74_52fc_98b3_4e97, 0xbfef_ffe6_2ecf_ab75, 0xbf74_530c_fe72_9484),
        (0x0000_0000_0000_0001, 0x0000_0000_0000_0001, 0x3ff0_0000_0000_0000, 0x0000_0000_0000_0001),
    ];
    for (x, s, c, t) in cases {
        let x = f64::from_bits(x);
        assert_eq!(raw::sin(x).to_bits(), s, "sin({x:e})");
        assert_eq!(raw::cos(x).to_bits(), c, "cos({x:e})");
        assert_eq!(raw::tan(x).to_bits(), t, "tan({x:e})");
        assert_eq!(raw::sin(-x).to_bits(), s ^ (1 << 63));
        assert_eq!(raw::cos(-x).to_bits(), c);
        assert_eq!(raw::tan(-x).to_bits(), t ^ (1 << 63));
    }
}

#[test]
fn exceptional_values_keep_their_sign_and_normalization() {
    for zero in [0.0_f64, -0.0] {
        assert_eq!(raw::exp(zero), 1.0);
        assert_eq!(raw::sin(zero).to_bits(), zero.to_bits());
        assert_eq!(raw::tan(zero).to_bits(), zero.to_bits());
        assert_eq!(raw::cos(zero), 1.0);
    }
    assert!(raw::powf(-2.0, 0.5).is_nan());
    assert_eq!(raw::powf(-0.0, -3.0), f64::NEG_INFINITY);
    assert_eq!(raw::exp(f64::NEG_INFINITY), 0.0);
    assert_eq!(raw::exp(f64::INFINITY), f64::INFINITY);
    assert!(pinewasm_num::pure_exp(1_000.0).is_nan());
    assert!(pinewasm_num::pure_pow(f64::MAX, 2.0).is_nan());
    for value in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
        assert!(raw::sin(value).is_nan());
        assert!(raw::cos(value).is_nan());
        assert!(raw::tan(value).is_nan());
    }
}
