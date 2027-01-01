# Interoperabilidade ADIF

O projeto suporta os campos necessários ao aplicativo e preserva campos desconhecidos quando possível. Isto não representa suporte integral a todo o universo ADIF.

## Compatibilidade

| Recurso | Import | Export |
|---|---:|---:|
| QSO comum | sim | sim |
| Header | sim | header canônico |
| DMR suportado | sim | sim |
| FT8 suportado | sim | sim |
| D-STAR suportado | `MODE=DSTAR` histórico ou `DIGITALVOICE` + `DSTAR` | `DIGITALVOICE` + `DSTAR` canônico |
| YSF/System Fusion suportado | `MODE=C4FM` histórico ou `DIGITALVOICE` + `C4FM` | `DIGITALVOICE` + `C4FM` canônico |
| Campos desconhecidos | preserva | preserva |
| Tipos de campos desconhecidos | preserva | preserva |
| Unicode UTF-8 | sim | sim |
| LF e CRLF | sim | LF canônico |
| BOM UTF-8 inicial | sim | não emitido |

## Campos comuns

Campos obrigatórios para converter um registro em QSO:

- `CALL`;
- `QSO_DATE` (`YYYYMMDD`);
- `TIME_ON` (`HHMM` ou `HHMMSS`);
- `FREQ` em MHz com até seis casas, ou `BAND` válido quando `FREQ` está ausente;
- `MODE`.

Opcionais modelados:

- `BAND`;
- `RST_SENT`;
- `RST_RCVD`;
- `GRIDSQUARE`;
- `NAME`;
- `QTH`;
- `COMMENT`, com `NOTES` como alias de importação.

Callsign, modo e grid são normalizados para uppercase. Valores comuns passam pelas validações do domínio. Frequência é convertida sem ponto flutuante e preserva resolução de 1 Hz.

## D-STAR

O modo de domínio é `DSTAR`. Na importação são aceitas duas formas:

- canônica: `MODE=DIGITALVOICE` e `SUBMODE=DSTAR`;
- histórica: `MODE=DSTAR`.

A exportação sempre usa a forma canônica `DIGITALVOICE` + `DSTAR`. O subconjunto modelado contém reflector, module, MYCALL, URCALL, RPT1, RPT2 e notes. `STATION_CALLSIGN` é o campo ADIF canônico usado para MYCALL; `APP_DHRL_DSTAR_MYCALL` permanece aceito como alias de importação. Se ambos aparecerem com valores diferentes, o registro é recusado em vez de perder informação silenciosamente. Os demais valores D-STAR usam as extensões descritas em [`ADIF-EXTENSIONS.md`](ADIF-EXTENSIONS.md).

Esse mapeamento não representa suporte total a D-STAR, a todos os equipamentos ou a todos os campos/dialetos ADIF relacionados.

## YSF / System Fusion

O modo de domínio é `C4FM`; `YSF` e `SYSTEM FUSION` são aliases de entrada da UI, não valores persistidos. A importação aceita `MODE=DIGITALVOICE` + `SUBMODE=C4FM` e o formato histórico `MODE=C4FM`; a exportação sempre usa a forma canônica `DIGITALVOICE` + `C4FM`.

O subconjunto modelado contém room, WIRES-X node, repeater, network, access type (`simplex`, `repeater` ou `hotspot`), TX/RX DG-ID (`00`–`99`) e notes. Os nomes privados exatos estão em [`ADIF-EXTENSIONS.md`](ADIF-EXTENSIONS.md).

## Integridade e reconciliação

`ModeMetadata` consolida as variantes `Generic`, `Dmr`, `Ft8`, `Dstar` e `Ysf`. Um agregado só é válido quando a variante corresponde ao modo normalizado: `DMR`, `FT8`, `DSTAR`, `C4FM` ou, para os demais modos, `Generic`. A persistência recusa combinações incompatíveis e mudanças de modo removem metadata específica anterior na mesma transação.

Na importação, campos conhecidos do modo são consumidos como metadata. Campos desconhecidos continuam em extras. Ao persistir ou exportar, a reconciliação remove dos extras nomes que passaram a ser conhecidos para o modo atual, evitando valores privados duplicados ou obsoletos sem descartar extras realmente desconhecidos.

## Parser

- comprimentos são bytes UTF-8, não quantidade de caracteres;
- tags e tipos são case-insensitive e normalizados para uppercase;
- preâmbulo textual antes da primeira tag é tolerado;
- importação aceita no máximo 64 MiB e 200 mil QSOs, somente arquivo regular; acima do teto o erro orienta dividir o arquivo antes da leitura completa;
- UTF-8 é o formato canônico; Latin-1/Windows-1252 e UTF-16 detectados são transcodificados com aviso;
- entrada vazia/whitespace é sinalizada como importação vazia;
- entrada não vazia sem tag é erro;
- nomes com caracteres estruturais/whitespace e tipos malformados são recusados;
- registros estruturais quebrados retornam erro com byte offset;
- arquivo sintaticamente válido pode conter registro semanticamente inválido; o preview reporta esse registro sem gravá-lo.

## Header exportado

O exporter usa:

- `ADIF_VER=3.1.4`;
- `PROGRAMID=Digital Ham Radio Logbook`;
- `PROGRAMVERSION` igual à versão compilada.

O header original de um arquivo importado não é persistido por QSO; uma exportação cria header canônico da aplicação.

## Duplicidade

A identidade de duplicado usa callsign base (sem sufixo portátil), modo canônico (aliases YSF/D-STAR contam como o mesmo modo), tolerância padrão de 60 segundos e 1 kHz. O preview lista o que difere e a importação faz merge não destrutivo: preenche somente campos vazios do registro existente e adiciona extras ainda ausentes, sem sobrescrever valores já presentes.

## Corpus

Fixtures sintéticas e sem dados pessoais estão em `tests/fixtures/adif/`, incluindo Latin-1, UTF-16, nome de campo inválido e versão futura recusada.

## Limitações

- o documento é carregado em memória dentro dos tetos de importação;
- tipos explícitos de campos conhecidos são canonicalizados, não preservados;
- ordem relativa entre unknown fields é preservada, mas sua posição entre campos conhecidos não;
- ADIF é intercâmbio; backup SQLite continua sendo o mecanismo de recuperação integral recomendado.

Extensões privadas estão especificadas em [`ADIF-EXTENSIONS.md`](ADIF-EXTENSIONS.md).
