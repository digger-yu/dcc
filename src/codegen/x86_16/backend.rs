// src/codegen/x86_16/backend.rs —— `-m16` 后端的 Backend trait 实现。

use super::{object, Codegen};
use crate::cli::Arch;
use crate::codegen::shared::backend::{
    Backend, CommonImage, CompileInput, ObjectRelocs, ObjectSymbols, TlsImage,
};
use crate::codegen::shared::features::{AsmLevel, Feature, FeatureSet, ObjectFmt};
use crate::diagnostics::{Diagnostic, Span};
use crate::ir::Module;

impl Backend for Codegen {
    fn arch(&self) -> Arch {
        // Arch 不新增变体（方案 D2）：-m16 仍是 x86 目标，只有 codegen 路由不同。
        Arch::X86_64
    }

    fn features(&self) -> FeatureSet {
        FeatureSet {
            features: vec![
                Feature::CoreArith,
                Feature::CoreCall,
                Feature::InlineAsm(AsmLevel::Minimal),
                Feature::ObjectFormat(ObjectFmt::Elf),
            ],
        }
    }

    fn compile(&mut self, input: &CompileInput<'_>) -> Result<CommonImage, Vec<Diagnostic>> {
        self.source_name = input.opts.source_name.clone();
        self.relocatable = input.opts.relocatable || input.opts.emit_asm;
        self.compile_program(input.module.source());
        self.prof_dump();

        Ok(CommonImage {
            code: self.code.clone(),
            rodata: self.rodata.clone(),
            data: self.data.clone(),
            bss: self.bss_size,
            tls: TlsImage::default(),
            symbols: ObjectSymbols {
                globals: self
                    .symbols
                    .iter()
                    .filter(|s| s.bind != crate::codegen::shared::elf::STB_LOCAL)
                    .map(|s| s.name.clone())
                    .collect(),
                locals: vec![],
                imports: vec![],
            },
            relocs: ObjectRelocs { rellocs: vec![] },
            extra_sections: vec![],
            diagnostics: self.diagnostics.clone(),
            func_sizes: self
                .func_sizes
                .iter()
                .map(|(k, v)| (k.clone(), *v))
                .collect(),
            asm_passthrough: vec![],
            asm_passthrough_regions: vec![],
        })
    }

    fn render_asm(&mut self, _input: &CompileInput<'_>) -> Result<Vec<u8>, Vec<Diagnostic>> {
        // 方案 D8：第一版明确报错，不静默产出半成品文本。
        Err(vec![Diagnostic::err(
            "E0363",
            "x86-16 (-m16) does not support -S text output yet".to_string(),
            Span::point(&self.source_name, 0, 0),
        )])
    }

    fn render_asm_from_state(&mut self, _module: &Module) -> Result<Vec<u8>, Vec<Diagnostic>> {
        Err(vec![Diagnostic::err(
            "E0363",
            "x86-16 (-m16) does not support --asm-fallback=gas yet".to_string(),
            Span::point(&self.source_name, 0, 0),
        )])
    }

    fn build_object(&mut self) -> Result<Vec<u8>, Vec<Diagnostic>> {
        Ok(object::build_object(self))
    }
}
