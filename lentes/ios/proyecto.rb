# Genera Lentes.xcodeproj con la gema xcodeproj: ruby proyecto.rb
require 'xcodeproj'

ID = 'io.github.erickrobledo3.lentes'
Dir.chdir(__dir__)
proyecto = Xcodeproj::Project.new('Lentes.xcodeproj')

paquete = proyecto.new(Xcodeproj::Project::Object::XCRemoteSwiftPackageReference)
paquete.repositoryURL = 'https://github.com/facebook/meta-wearables-dat-ios'
paquete.requirement = { 'kind' => 'exactVersion', 'version' => '1.2.0' }
proyecto.root_object.package_references << paquete

usar = lambda do |destino, producto|
  dependencia = proyecto.new(Xcodeproj::Project::Object::XCSwiftPackageProductDependency)
  dependencia.package = paquete
  dependencia.product_name = producto
  destino.package_product_dependencies << dependencia
  archivo = proyecto.new(Xcodeproj::Project::Object::PBXBuildFile)
  archivo.product_ref = dependencia
  destino.frameworks_build_phase.files << archivo
end
ajustar = lambda do |destino, ajustes|
  destino.build_configurations.each { |c| c.build_settings.merge!(ajustes) }
end
comunes = {
  'SWIFT_VERSION' => '5.0', 'IPHONEOS_DEPLOYMENT_TARGET' => '17.2', 'CODE_SIGN_STYLE' => 'Manual',
  'PRODUCT_NAME' => '$(TARGET_NAME)', 'TARGETED_DEVICE_FAMILY' => '1,2'
}

app = proyecto.new_target(:application, 'Lentes', :ios, '17.2', nil, :swift)
grupo = proyecto.new_group('App', 'App')
app.add_file_references(Dir['App/*.swift'].sort.map { |f| grupo.new_file(File.basename(f)) })
app.add_resources([grupo.new_file('panel/index.html')])
%w[MWDATCore MWDATCamera MWDATMotion MWDATSpeech MWDATInputs].each { |p| usar.(app, p) }
ajustar.(app, comunes.merge(
  'PRODUCT_BUNDLE_IDENTIFIER' => ID, 'INFOPLIST_FILE' => 'App/Info.plist', 'GENERATE_INFOPLIST_FILE' => 'NO',
  'CODE_SIGN_ENTITLEMENTS' => 'App/Lentes.entitlements', 'MARKETING_VERSION' => '0.1.0',
  'CURRENT_PROJECT_VERSION' => '1', 'LD_RUNPATH_SEARCH_PATHS' => ['$(inherited)', '@executable_path/Frameworks'],
  'ASSETCATALOG_COMPILER_APPICON_NAME' => ''
))

pruebas = proyecto.new_target(:unit_test_bundle, 'LentesPruebas', :ios, '17.2', nil, :swift)
grupo = proyecto.new_group('Pruebas', 'Pruebas')
pruebas.add_file_references(Dir['Pruebas/*.swift'].sort.map { |f| grupo.new_file(File.basename(f)) })
pruebas.add_resources(%w[video.mp4 foto.jpg].map { |f| grupo.new_file(f) })
pruebas.add_dependency(app)
usar.(pruebas, 'MWDATMockDevice')
ajustar.(pruebas, comunes.merge(
  'PRODUCT_BUNDLE_IDENTIFIER' => "#{ID}.pruebas", 'GENERATE_INFOPLIST_FILE' => 'YES',
  'TEST_HOST' => '$(BUILT_PRODUCTS_DIR)/Lentes.app/Lentes', 'BUNDLE_LOADER' => '$(TEST_HOST)',
  'LD_RUNPATH_SEARCH_PATHS' => ['$(inherited)', '@executable_path/Frameworks', '@loader_path/Frameworks']
))
# Para que las pruebas puedan usar @testable.
app.build_configurations.each { |c| c.build_settings['ENABLE_TESTABILITY'] = c.name == 'Debug' ? 'YES' : 'NO' }

proyecto.save
esquema = Xcodeproj::XCScheme.new
esquema.configure_with_targets(app, pruebas)
esquema.save_as(proyecto.path, 'Lentes')
puts "Lentes.xcodeproj: #{proyecto.targets.map { |d| "#{d.name} (#{d.source_build_phase.files.count} archivos)" }.join(', ')}"
