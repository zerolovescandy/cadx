use acadrust::{CadDocument, EntityType};
use serde::{Deserialize, Serialize};

use crate::cad::text::strip_mtext_formatting;
use crate::cad::units::convert_length;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CadLocale {
    #[default]
    Neutral,
    PtBr,
    EnCa,
    FrCa,
    EnUs,
    EnGb,
    Es,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpeningUnit {
    Cm,
    Mm,
    Inches,
}

#[derive(Debug, Clone, Copy)]
pub struct LocaleStrings {
    pub project: &'static str,
    pub client: &'static str,
    pub address: &'static str,
    pub drawing_title: &'static str,
    pub phase: &'static str,
    pub author: &'static str,
    pub license_units: &'static str,
    pub unit_prefix: &'static str,
    pub scale: &'static str,
    pub date: &'static str,
    pub revision: &'static str,
    pub sheet: &'static str,
    pub office_fallback: &'static str,
    pub default_project: &'static str,
    pub default_title: &'static str,
    pub default_client: &'static str,
    pub default_address: &'static str,
    pub default_phase: &'static str,
    pub default_author: &'static str,
    pub area_schedule_title: &'static str,
    pub room_col: &'static str,
    pub area_col: &'static str,
    pub perim_col: &'static str,
    pub subtotal_label: &'static str,
    pub grand_total_label: &'static str,
    pub notes_title: &'static str,
    pub legend_title: &'static str,
    pub revisions_title: &'static str,
    pub scale_prefix: &'static str,
    pub up_label: &'static str,
    pub projection_label: &'static str,
    pub rev_col: &'static str,
    pub date_col: &'static str,
    pub desc_col: &'static str,
    pub resp_col: &'static str,
    pub perimeter_prefix: &'static str,
    pub legend_masonry: &'static str,
    pub legend_column: &'static str,
    pub legend_drywall: &'static str,
    pub legend_projection: &'static str,
    pub legend_wet_floor: &'static str,
    pub legend_permeable: &'static str,
    pub default_notes: [&'static str; 3],
}

impl CadLocale {
    pub fn parse(raw: Option<&str>) -> Self {
        let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
            return Self::Neutral;
        };
        let norm: String = s
            .to_ascii_lowercase()
            .chars()
            .map(|c| if c == '_' { '-' } else { c })
            .collect();
        match norm.as_str() {
            "neutral" | "iso" | "default" => Self::Neutral,
            "pt" | "pt-br" | "br" | "brasil" | "brazil" => Self::PtBr,
            "en-ca" | "ca" | "canada" | "en-cad" => Self::EnCa,
            "fr-ca" | "qc" | "quebec" | "fr" => Self::FrCa,
            "en-us" | "us" | "usa" => Self::EnUs,
            "en-gb" | "uk" | "en" | "gb" => Self::EnGb,
            "es" | "es-es" | "es-mx" | "es-ar" | "es-cl" => Self::Es,
            _ => Self::Neutral,
        }
    }

    pub fn decimal_sep(self) -> char {
        match self {
            Self::PtBr | Self::FrCa | Self::Es => ',',
            Self::Neutral | Self::EnCa | Self::EnUs | Self::EnGb => '.',
        }
    }

    pub fn format_float(self, val: f64, decimals: usize) -> String {
        let s = format!("{val:.decimals$}");
        if self.decimal_sep() == ',' {
            s.replace('.', ",")
        } else {
            s
        }
    }

    pub fn opening_unit(self, doc_insunits: i16) -> OpeningUnit {
        match self {
            Self::PtBr | Self::Es | Self::Neutral => OpeningUnit::Cm,
            Self::EnCa | Self::FrCa | Self::EnGb => OpeningUnit::Mm,
            Self::EnUs => {
                if doc_insunits == 1 || doc_insunits == 2 {
                    OpeningUnit::Inches
                } else {
                    OpeningUnit::Mm
                }
            }
        }
    }

    pub fn area_prefix(self) -> &'static str {
        match self {
            Self::PtBr | Self::Es => "A: ",
            Self::FrCa => "S: ",
            Self::Neutral | Self::EnCa | Self::EnUs | Self::EnGb => "",
        }
    }

    pub fn format_opening_dim(self, doc: &CadDocument, width: f64, height: f64, sill: Option<f64>) -> String {
        let insunits = doc.header.insertion_units;
        let o_unit = self.opening_unit(insunits);
        let target_code = match o_unit {
            OpeningUnit::Cm => 5,
            OpeningUnit::Mm => 4,
            OpeningUnit::Inches => 1,
        };
        let to_target = |v: f64| -> f64 {
            if insunits == 0 {
                match o_unit {
                    OpeningUnit::Cm => if v < 10.0 { v * 100.0 } else { v },
                    OpeningUnit::Mm => if v < 20.0 { v * 1000.0 } else { v },
                    OpeningUnit::Inches => if v < 20.0 { v * 39.3700787 } else { v },
                }
            } else {
                convert_length(v, insunits, target_code).unwrap_or(match o_unit {
                    OpeningUnit::Cm => v * 100.0,
                    OpeningUnit::Mm => v * 1000.0,
                    OpeningUnit::Inches => v * 39.3700787,
                })
            }
        };
        let fmt_num = |v_raw: f64| -> String {
            let v = to_target(v_raw);
            if o_unit == OpeningUnit::Inches {
                format!("{}\"", v.round() as i64)
            } else if (v - v.round()).abs() < 0.05 {
                format!("{}", v.round() as i64)
            } else {
                self.format_float(v, 1)
            }
        };
        let w_s = fmt_num(width);
        let h_s = fmt_num(height);
        if self == Self::Neutral {
            match sill.filter(|p| p.is_finite() && *p >= 0.0) {
                Some(p) => format!("{w_s}x{h_s}/{}", fmt_num(p)),
                None => format!("{w_s}x{h_s}"),
            }
        } else {
            match sill.filter(|p| p.is_finite() && *p >= 0.0) {
                Some(p) => format!("{w_s} x {h_s} / {}", fmt_num(p)),
                None => format!("{w_s} x {h_s}"),
            }
        }
    }

    pub fn format_level_str(self, raw: &str) -> String {
        let trimmed = raw.trim();
        if self.decimal_sep() == ',' {
            trimmed.replace('.', ",")
        } else if self != Self::Neutral {
            trimmed.replace(',', ".")
        } else {
            trimmed.to_string()
        }
    }

    pub fn detect_decimal_sep_from_doc(doc: &CadDocument) -> char {
        for ent in doc.model_space_entities() {
            let raw = match ent {
                EntityType::Text(t) => Some(t.value.as_str()),
                EntityType::MText(m) => Some(m.value.as_str()),
                _ => None,
            };
            let Some(r) = raw else {
                continue;
            };
            let plain = strip_mtext_formatting(r);
            let bytes = plain.as_bytes();
            for (i, &b) in bytes.iter().enumerate() {
                if b == b','
                    && i > 0
                    && i + 1 < bytes.len()
                    && bytes[i - 1].is_ascii_digit()
                    && bytes[i + 1].is_ascii_digit()
                {
                    return ',';
                }
            }
        }
        '.'
    }

    pub fn strings(self) -> LocaleStrings {
        match self {
            Self::PtBr | Self::Neutral => LocaleStrings {
                project: "PROJETO / OBRA",
                client: "CLIENTE / PROPRIETARIO",
                address: "LOCAL / ENDERECO",
                drawing_title: "CONTEUDO / PRANCHA",
                phase: "FASE / ETAPA",
                author: "RESPONSAVEL TECNICO / AUTOR",
                license_units: "REGISTRO / UNIDADE",
                unit_prefix: "UNID.:",
                scale: "ESCALA",
                date: "DATA",
                revision: "REV.",
                sheet: "FOLHA",
                office_fallback: "ARQUITETURA",
                default_project: "PROJETO DE ARQUITETURA",
                default_title: "PLANTA BAIXA ARQUITETONICA",
                default_client: "PROPRIETARIO / CLIENTE",
                default_address: "A DEFINIR",
                default_phase: "PROJETO EXECUTIVO",
                default_author: "RESP. TECNICO",
                area_schedule_title: "QUADRO DE AREAS",
                room_col: "AMBIENTE",
                area_col: "AREA (m²)",
                perim_col: "PERIM. (m)",
                subtotal_label: "SUBTOTAL",
                grand_total_label: "TOTAL GERAL",
                notes_title: "OBSERVACOES GERAIS",
                legend_title: "LEGENDA",
                revisions_title: "REVISOES",
                scale_prefix: "ESC:",
                up_label: "SOBE",
                projection_label: "PROJ. COBERTURA",
                rev_col: "REV.",
                date_col: "DATA",
                desc_col: "DESCRICAO",
                resp_col: "RESP.",
                perimeter_prefix: "Perímetro:",
                legend_masonry: "ALVENARIA EM CORTE",
                legend_column: "PILAR / CONCRETO",
                legend_drywall: "PAREDE DRYWALL",
                legend_projection: "PROJECAO COBERTURA",
                legend_wet_floor: "PISO EXTERNO / MOLH.",
                legend_permeable: "AREA PERMEAVEL",
                default_notes: [
                    "1. Cotas de paredes acabadas em metros; esquadrias em cm.",
                    "2. Niveis indicados em piso acabado (NA).",
                    "3. Conferir todas as medidas em obra antes da execucao.",
                ],
            },
            Self::EnCa | Self::EnUs | Self::EnGb => LocaleStrings {
                project: "PROJECT",
                client: "CLIENT / OWNER",
                address: "SITE ADDRESS",
                drawing_title: "DRAWING TITLE",
                phase: "PHASE / ISSUE",
                author: "ARCHITECT / AUTHOR",
                license_units: "LICENSE / UNITS",
                unit_prefix: "UNITS:",
                scale: "SCALE",
                date: "DATE",
                revision: "REV.",
                sheet: "SHEET",
                office_fallback: "ARCHITECTURE",
                default_project: "ARCHITECTURAL PROJECT",
                default_title: "GROUND FLOOR PLAN",
                default_client: "CLIENT / OWNER",
                default_address: "TBD",
                default_phase: "CONSTRUCTION SET",
                default_author: "ARCHITECT",
                area_schedule_title: "AREA SCHEDULE",
                room_col: "ROOM / SPACE",
                area_col: "AREA (m²)",
                perim_col: "PERIM. (m)",
                subtotal_label: "SUBTOTAL",
                grand_total_label: "GRAND TOTAL",
                notes_title: "GENERAL NOTES",
                legend_title: "LEGEND",
                revisions_title: "REVISIONS",
                scale_prefix: "SCALE:",
                up_label: "UP",
                projection_label: "ROOF OVERHANG",
                rev_col: "REV.",
                date_col: "DATE",
                desc_col: "DESCRIPTION",
                resp_col: "BY",
                perimeter_prefix: "Perimeter:",
                legend_masonry: "MASONRY WALL",
                legend_column: "STRUCT. COLUMN",
                legend_drywall: "GYPSUM PARTITION",
                legend_projection: "ROOF PROJECTION",
                legend_wet_floor: "EXTERIOR / WET FLOOR",
                legend_permeable: "LANDSCAPE / PERMEABLE",
                default_notes: [
                    "1. Verify all dimensions on site prior to construction.",
                    "2. Room dimensions in meters; openings in millimeters.",
                    "3. Level marks refer to finished floor elevations (FFL).",
                ],
            },
            Self::FrCa => LocaleStrings {
                project: "PROJET",
                client: "CLIENT / PROPRIETAIRE",
                address: "ADRESSE DU SITE",
                drawing_title: "TITRE DU DESSIN",
                phase: "PHASE / EMISSION",
                author: "ARCHITECTE / AUTEUR",
                license_units: "PERMIS / UNITES",
                unit_prefix: "UNITES:",
                scale: "ECHELLE",
                date: "DATE",
                revision: "REV.",
                sheet: "FEUILLE",
                office_fallback: "ARCHITECTURE",
                default_project: "PROJET D'ARCHITECTURE",
                default_title: "PLAN DU REZ-DE-CHAUSSEE",
                default_client: "CLIENT / PROPRIETAIRE",
                default_address: "A DEFINIR",
                default_phase: "EXECUTION",
                default_author: "ARCHITECTE",
                area_schedule_title: "TABLEAU DES SURFACES",
                room_col: "PIECE",
                area_col: "SURFACE (m²)",
                perim_col: "PERIM. (m)",
                subtotal_label: "SOUS-TOTAL",
                grand_total_label: "TOTAL GENERAL",
                notes_title: "NOTES GENERALES",
                legend_title: "LEGENDE",
                revisions_title: "REVISIONS",
                scale_prefix: "ECH:",
                up_label: "MONTE",
                projection_label: "DEBORD DE TOIT",
                rev_col: "REV.",
                date_col: "DATE",
                desc_col: "DESCRIPTION",
                resp_col: "PAR",
                perimeter_prefix: "Perimetre:",
                legend_masonry: "MUR MACONNERIE",
                legend_column: "POTEAU BETON",
                legend_drywall: "CLOISON GYPSE",
                legend_projection: "PROJECTION TOIT",
                legend_wet_floor: "SOL EXTERIEUR",
                legend_permeable: "AIRE PERMEABLE",
                default_notes: [
                    "1. Verifier toutes les dimensions sur chantier.",
                    "2. Cotes des murs en metres; ouvertures en millimetres.",
                    "3. Niveaux indiques en plancher fini.",
                ],
            },
            Self::Es => LocaleStrings {
                project: "PROYECTO / OBRA",
                client: "CLIENTE / PROPIETARIO",
                address: "UBICACION",
                drawing_title: "PLANO / CONTENIDO",
                phase: "FASE / ETAPA",
                author: "RESPONSABLE TECNICO",
                license_units: "REGISTRO / UNIDAD",
                unit_prefix: "UNID.:",
                scale: "ESCALA",
                date: "FECHA",
                revision: "REV.",
                sheet: "LAMINA",
                office_fallback: "ARQUITECTURA",
                default_project: "PROYECTO ARQUITECTONICO",
                default_title: "PLANTA ARQUITECTONICA",
                default_client: "PROPIETARIO / CLIENTE",
                default_address: "POR DEFINIR",
                default_phase: "PROYECTO EJECUTIVO",
                default_author: "ARQ. RESPONSABLE",
                area_schedule_title: "CUADRO DE AREAS",
                room_col: "AMBIENTE",
                area_col: "AREA (m²)",
                perim_col: "PERIM. (m)",
                subtotal_label: "SUBTOTAL",
                grand_total_label: "TOTAL GENERAL",
                notes_title: "NOTAS GENERALES",
                legend_title: "LEYENDA",
                revisions_title: "REVISIONES",
                scale_prefix: "ESC:",
                up_label: "SUBE",
                projection_label: "PROY. CUBIERTA",
                rev_col: "REV.",
                date_col: "FECHA",
                desc_col: "DESCRIPCION",
                resp_col: "RESP.",
                perimeter_prefix: "Perimetro:",
                legend_masonry: "MURO MAMPOSTERIA",
                legend_column: "PILAR HORMIGON",
                legend_drywall: "TABIQUE LIVIANO",
                legend_projection: "PROY. CUBIERTA",
                legend_wet_floor: "PISO EXTERIOR",
                legend_permeable: "AREA PERMEABLE",
                default_notes: [
                    "1. Cotas de muros en metros; carpinterias en centimetros.",
                    "2. Niveles indicados en piso terminado.",
                    "3. Verificar todas las medidas en obra.",
                ],
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn regional_formatting_matches_pt_br_and_canada_standards() {
        let br = CadLocale::parse(Some("pt-BR"));
        assert_eq!(br.decimal_sep(), ',');
        assert_eq!(br.format_float(20.5, 2), "20,50");
        assert_eq!(br.format_level_str("+0.15"), "+0,15");
        assert_eq!(br.strings().area_schedule_title, "QUADRO DE AREAS");

        let ca_en = CadLocale::parse(Some("en-CA"));
        assert_eq!(ca_en.decimal_sep(), '.');
        assert_eq!(ca_en.format_float(20.5, 2), "20.50");
        assert_eq!(ca_en.opening_unit(6), OpeningUnit::Mm);
        assert_eq!(ca_en.strings().area_schedule_title, "AREA SCHEDULE");

        let ca_fr = CadLocale::parse(Some("fr-CA"));
        assert_eq!(ca_fr.decimal_sep(), ',');
        assert_eq!(ca_fr.opening_unit(6), OpeningUnit::Mm);
        assert_eq!(ca_fr.strings().area_schedule_title, "TABLEAU DES SURFACES");

        let mut doc = CadDocument::new();
        doc.header.insertion_units = 6;
        assert_eq!(br.format_opening_dim(&doc, 0.90, 2.10, None), "90 x 210");
        assert_eq!(
            ca_en.format_opening_dim(&doc, 1.50, 1.20, Some(1.00)),
            "1500 x 1200 / 1000"
        );
    }
}
